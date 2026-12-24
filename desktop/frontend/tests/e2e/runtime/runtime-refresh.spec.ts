import { expect, test, type Page } from "../../support/bun-playwright";
import { editSource } from "../source-actions";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";
import { openGatewayApi } from "../operations/helpers";
import type { CandidateRuntimeSnapshot, RuntimeSnapshot } from "@/features/relay/api/types";

type RuntimeRead = "get_local_runtime_state" | "get_local_runtime_order";

type HeldSnapshotWindow = {
  __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
  __HELD_SNAPSHOTS__?: Partial<Record<RuntimeRead, () => void>>;
};

type RoutingRecoveryWindow = HeldSnapshotWindow & { __RECOVER_RUNTIME__: () => void };

async function mockRoutingRecovery(page: Page) {
  return page.evaluate(async () => {
    const target = window as unknown as RoutingRecoveryWindow;
    const native = target.__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    const snapshot = await invoke("get_local_runtime_state") as RuntimeSnapshot;
    const account = snapshot.accounts.find((item) => item.inPool && !item.routeInactive)!;
    const memberKey = `account:${account.id}`;
    Object.assign(account, { operationalStatus: "unavailable", lastErrorCode: null, routingBlockReason: null, quotaRefreshStatus: "updated" });
    const candidate: CandidateRuntimeSnapshot = {
      candidateId: account.id, memberKey, kind: "oauth_account", runtimeId: 1, activityRevision: 0,
      available: false, inFlight: 0, activeRequestCount: 0, activeModels: [],
      dispatches: 0, halfOpen: false, lastUsedAtMs: null, nextRetryAtMs: null,
    };
    const poolRotation = { inventoryRevision: 1, preset: null,
      memberOrder: [memberKey], memberStatuses: { [memberKey]: "unavailable" } } satisfies NonNullable<RuntimeSnapshot["gateway"]["poolRotation"]>;
    snapshot.gateway.routingOrder = [candidate];
    snapshot.gateway.poolRotation = poolRotation;
    target.__RECOVER_RUNTIME__ = () => {
      candidate.available = true;
      candidate.activityRevision = 2;
      snapshot.gateway.poolRotation = { ...poolRotation, memberStatuses: { [memberKey]: "rotation" } };
    };
    native.invoke = async (command, args, options) => {
      if (command === "get_local_runtime_state") return structuredClone(snapshot);
      if (command === "get_local_runtime_order") return structuredClone({
        routingOrder: snapshot.gateway.routingOrder, poolRotation: snapshot.gateway.poolRotation,
      });
      return invoke(command, args, options);
    };
    return { id: account.id, label: account.label };
  });
}

for (const surface of ["Pool", "Connections"] as const) {
  test(`${surface} shows an occupied image lane as busy, not unavailable`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", populated: true, accountCount: 1, quotaAvailable: true, usageActive: false });
    await page.goto("/");
    const account = await page.evaluate(async () => {
      const testWindow = window as unknown as HeldSnapshotWindow & { __FINISH_IMAGE__?: () => void };
      const native = testWindow.__TAURI_INTERNALS__;
      const invoke = native.invoke;
      const snapshot = await invoke("get_local_runtime_state") as RuntimeSnapshot;
      const account = snapshot.accounts.find((item) => item.inPool && !item.routeInactive)!;
      Object.assign(account, { operationalStatus: "rotation", lastErrorCode: null, routingBlockReason: null, quotaRefreshStatus: "updated" });
      const candidate: CandidateRuntimeSnapshot = {
        candidateId: account.id, memberKey: `account:${account.id}`, kind: "oauth_account", runtimeId: 1, activityRevision: 1,
        available: false, capacityWait: true, quotaWait: false, inFlight: 0,
        activeRequestCount: 1, activeModels: [{ model: "gpt-image-2.6-sunburst", requestCount: 1 }],
        dispatches: 0, halfOpen: false, lastUsedAtMs: null, nextRetryAtMs: null,
      };
      snapshot.gateway.routingOrder = [candidate];
      snapshot.gateway.poolRotation = { inventoryRevision: 1, preset: null,
        memberOrder: [`account:${account.id}`], memberStatuses: { [`account:${account.id}`]: "rotation" } };
      testWindow.__FINISH_IMAGE__ = () => Object.assign(candidate, {
        available: true, capacityWait: false, activityRevision: 2, activeRequestCount: 0, activeModels: [],
      });
      native.invoke = async (command, args, options) => {
        if (command === "get_local_runtime_state") return structuredClone(snapshot);
        if (command === "get_local_runtime_order") return structuredClone({
          routingOrder: snapshot.gateway.routingOrder, poolRotation: snapshot.gateway.poolRotation,
        });
        return invoke(command, args, options);
      };
      return { id: account.id, label: account.label };
    });
    await emitTauriEvent(page, "zenith-state-changed", null);
    await page.getByRole("button", { name: surface, exact: true }).click();
    const card = page.locator(surface === "Pool" ? ".pool-member-card" : ".account-card").filter({ hasText: account.label });
    const status = card.locator(".relay-status-icon").first();
    await expect(status).toHaveAttribute("data-status", "warning");
    await expect(status).not.toHaveAttribute("aria-label", "Unavailable");
    await page.evaluate(() => (window as unknown as { __FINISH_IMAGE__: () => void }).__FINISH_IMAGE__());
    await emitTauriEvent(page, "zenith-runtime-activity", { candidateId: account.id, memberKey: `account:${account.id}`, runtimeId: 1, revision: 2,
      inFlight: 0, activeRequestCount: 0, activeModels: [] });
    await expect(status).toHaveAttribute("data-status", "ready");
  });

  test(`${surface} keeps lightweight recovery after a stale full snapshot`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", populated: true, accountCount: 1, quotaAvailable: true, usageActive: false });
    await page.goto("/");
    const account = await mockRoutingRecovery(page);
    await emitTauriEvent(page, "zenith-state-changed", null);
    await page.getByRole("button", { name: surface, exact: true }).click();
    const card = page.locator(surface === "Pool" ? ".pool-member-card" : ".account-card").filter({ hasText: account.label });
    const status = card.locator(".relay-status-icon").first();
    await expect(status).toHaveAttribute("data-status", "error");
    await holdNextSnapshot(page);
    await emitTauriEvent(page, "zenith-state-changed", null);
    await waitForHeldSnapshot(page);
    await holdNextSnapshot(page, "get_local_runtime_order");
    await page.evaluate(() => (window as unknown as RoutingRecoveryWindow).__RECOVER_RUNTIME__());
    await emitTauriEvent(page, "zenith-runtime-activity", { candidateId: account.id, memberKey: `account:${account.id}`, runtimeId: 1, revision: 1,
      inFlight: 0, activeRequestCount: 0, activeModels: [] });
    await waitForHeldSnapshot(page, "get_local_runtime_order");
    // Deliver both before React can render the first result.
    await releaseSnapshot(page, "get_local_runtime_order", "get_local_runtime_state");
    expect(await status.getAttribute("data-status")).toBe("ready");
    await expect(status).toHaveAttribute("aria-label", "In rotation");
  });
}

test("a stale lightweight snapshot cannot replace a newer full recovery", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, accountCount: 1, quotaAvailable: true, usageActive: false });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  const account = await mockRoutingRecovery(page);
  await holdNextSnapshot(page, "get_local_runtime_order");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await waitForHeldSnapshot(page, "get_local_runtime_order");
  const status = page.locator(".pool-member-card").filter({ hasText: account.label }).locator(".relay-status-icon").first();
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(status).toHaveAttribute("data-status", "error");
  await page.evaluate(() => (window as unknown as RoutingRecoveryWindow).__RECOVER_RUNTIME__());
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(status).toHaveAttribute("data-status", "ready");
  await releaseSnapshot(page, "get_local_runtime_order");
  expect(await status.getAttribute("data-status")).toBe("ready");
});

test("image activity before a native route is shared by Pool and Connections", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, quotaAvailable: true, usageActive: false,
    accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true });
  const activity = {
    candidateId: "synthetic-image-route", memberKey: "account:account_synthetic_1", runtimeId: 1, revision: 1,
    inFlight: 0, activeRequestCount: 1, activeModels: [{ model: "gpt-image-2.6-sunburst", requestCount: 1 }],
  };
  type ImageRuntimeWindow = HeldSnapshotWindow & { __PUBLISH_IMAGE_ROUTE__: () => void };
  await page.addInitScript((activity) => {
    const target = window as unknown as ImageRuntimeWindow;
    const native = target.__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    let fullReads = 0;
    let order: CandidateRuntimeSnapshot[] = [];
    target.__PUBLISH_IMAGE_ROUTE__ = () => {
      const { revision, ...route } = activity;
      order = [{ ...route, kind: "oauth_account", activityRevision: revision, available: false,
        dispatches: 1, halfOpen: false, lastUsedAtMs: null, nextRetryAtMs: null }];
    };
    native.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_runtime_order") return { ...(result as object), routingOrder: order };
      if (command === "get_local_runtime_state") {
        const snapshot = result as RuntimeSnapshot;
        snapshot.gateway.routingOrder = order;
        for (const account of snapshot.accounts) account.operationalStatus = "unavailable";
        if (++fullReads === 2) {
          await new Promise<void>((resolve) => { (target.__HELD_SNAPSHOTS__ ??= {}).get_local_runtime_state = resolve; });
        }
      }
      return result;
    };
  }, activity);
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await holdNextSnapshot(page, "get_local_runtime_order");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await waitForHeldSnapshot(page, "get_local_runtime_order");
  const card = page.locator('.pool-member-card[data-member-kind="account"]');
  const status = card.locator(".relay-status-icon").first();
  await expect(card).toHaveAttribute("data-current", "false");
  await expect(status).toHaveAttribute("data-status", "error");

  await emitTauriEvent(page, "zenith-runtime-activity", activity);
  await expect(card).toHaveAttribute("data-current", "true");
  await expect(page.locator(".pool-active-models")).toHaveAttribute("data-active-request-count", "1");
  await expect(status).toHaveAttribute("data-status", "error");
  await releaseSnapshot(page, "get_local_runtime_order");
  expect(await card.getAttribute("data-current")).toBe("true");

  // An event-only row must not stop the bounded startup retries.
  await waitForHeldSnapshot(page);
  await releaseSnapshot(page);
  await expect.poll(() => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "get_local_runtime_state").length)).toBeGreaterThanOrEqual(3);
  expect(await card.getAttribute("data-current")).toBe("true");

  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const route = page.locator(".account-card .account-route-selector > button");
  await expect(route).toBeDisabled();
  await expect(route).toHaveAccessibleName(/Wait for active requests/);

  await page.evaluate(() => (window as unknown as ImageRuntimeWindow).__PUBLISH_IMAGE_ROUTE__());
  await holdNextSnapshot(page);
  await emitTauriEvent(page, "zenith-state-changed", null);
  await waitForHeldSnapshot(page);
  await emitTauriEvent(page, "zenith-runtime-activity", {
    ...activity, revision: 2, activeRequestCount: 0, activeModels: [],
  });
  await expect(route).toBeEnabled();
  await releaseSnapshot(page);
  expect(await route.isEnabled()).toBe(true);

  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await expect(card).toHaveAttribute("data-current", "false");
  await expect(status).toHaveAttribute("data-status", "error");
});

test("hidden windows defer fallback snapshots and catch up once on return", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  const reads = () => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: { command: string }[];
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === "get_local_runtime_state").length);
  const visibility = (value: string) => page.evaluate(value => {
    Object.defineProperty(document, "visibilityState", { configurable: true, value });
    document.dispatchEvent(new Event("visibilitychange"));
  }, value);
  const before = await reads();
  await visibility("hidden");
  await page.evaluate(() => (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke("stop_local_gateway"));
  await page.clock.fastForward(180_000);
  expect(await reads()).toBe(before);
  await visibility("visible");
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
  expect(await reads()).toBe(before + 1);
});

test("periodic snapshots recover missed state notifications", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await page.evaluate(async () => {
    await (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke("stop_local_gateway");
  });
  // No state event: the bounded fallback must reread the backend anyway.
  await page.clock.fastForward(60_000);
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
});

test("moving between live pages does not reset the fallback deadline", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  const reads = () => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: { command: string }[];
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === "get_local_runtime_state").length);
  const before = await reads();
  for (const name of ["Pool", "Connections"]) {
    await page.clock.fastForward(20_000);
    await page.getByRole("button", { name, exact: true }).click();
    await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", name.toLowerCase());
  }
  expect(await reads()).toBe(before);
  await page.clock.fastForward(20_000);
  await expect.poll(reads).toBe(before + 1);
});

for (const dirty of [false, true]) {
  test(`gateway snapshot changes refresh only a clean port field, dirty=${dirty}`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true, gatewayRunning: false });
    await page.goto("/");
    await openGatewayApi(page);
    const port = page.locator("#gateway-api-port");
    await expect(port).toHaveValue("14998");
    if (dirty) await port.fill("18001");
    await page.evaluate(async () => {
      await (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke("update_local_gateway_port", { port: 18002 });
    });
    // A normal action refreshes the snapshot while the port dialog is closed.
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: /^Start/ }).click();
    await expect(page.locator(".gateway-api-address")).toHaveText("http://127.0.0.1:18002/v1");
    await page.getByRole("button", { name: "Port and network" }).click();
    await expect(port).toHaveValue(dirty ? "18001" : "18002");
    if (dirty) {
      await port.press("Enter");
      await expect(page.locator(".gateway-api-address")).toHaveText("http://127.0.0.1:18001/v1");
      await expect(port).toHaveValue("18001");
    }
  });
}

test("a failed background snapshot marks the visible data stale until a successful read", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  const source = page.locator(".source-card").first();
  await expect(source).toBeVisible();
  await page.evaluate(() => {
    const target = window as unknown as RoutingRecoveryWindow;
    const native = target.__TAURI_INTERNALS__;
    const invoke = native.invoke;
    native.invoke = async (command, args, options) => {
      if (command === "get_local_runtime_state") throw { code: "io", message: "Synthetic failed read" };
      return invoke(command, args, options);
    };
    target.__RECOVER_RUNTIME__ = () => { native.invoke = invoke; };
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  const stale = page.getByRole("status").filter({ hasText: "Showing the last known state" });
  await expect(stale).toBeVisible();
  await expect(source).toBeVisible();
  await page.evaluate(() => (window as unknown as RoutingRecoveryWindow).__RECOVER_RUNTIME__());
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(stale).toHaveCount(0);
  await expect(source).toBeVisible();
});

test("source name, address and price drafts survive a background source refresh", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await editSource(page.locator(".source-card"));
  const editor = page.getByRole("dialog", { name: "Edit source", exact: true });
  await editor.getByLabel("Name", { exact: true }).fill("Unsaved source name");
  await editor.getByLabel("API address", { exact: true }).fill("https://draft.invalid/v1");
  await editor.getByRole("tab", { name: "Pricing", exact: true }).click();
  await expect(editor.locator(".source-price-group")).toHaveAttribute("open", "");
  const price = editor.getByRole("textbox", { name: "Input token price for gpt-5.4", exact: true });
  await price.fill("4.25");
  await page.evaluate(async () => {
    const invoke = (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke;
    const runtime = await invoke("get_local_runtime_state") as { sources: Array<{ id: string; [key: string]: unknown }> };
    const source = runtime.sources[0]!;
    await invoke("update_local_source", { input: { ...source, sourceId: source.id,
      name: "Externally updated source", baseUrl: "https://external.invalid/v1", modelPriceOverrides: {} } });
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  const updatedCard = page.locator(".source-card").filter({ hasText: "Externally updated source" });
  await expect(updatedCard.getByText("https://external.invalid/v1", { exact: true })).toBeVisible();
  await expect(price).toHaveValue("4.25");
  await editor.getByRole("tab", { name: "General", exact: true }).click();
  await expect(editor.getByLabel("Name", { exact: true })).toHaveValue("Unsaved source name");
  await expect(editor.getByLabel("API address", { exact: true })).toHaveValue("https://draft.invalid/v1");
});

async function holdNextSnapshot(page: Page, command: RuntimeRead = "get_local_runtime_state") {
  await page.evaluate((command) => {
    const testWindow = window as unknown as HeldSnapshotWindow;
    const internals = testWindow.__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    const held = testWindow.__HELD_SNAPSHOTS__ ??= {};
    let hold = true;
    internals.invoke = async (name, args, options) => {
      if (name !== command || !hold) return invoke(name, args, options);
      hold = false;
      // Capture the state before a later mutation, then deliver it last.
      const snapshot = await invoke(name, args, options);
      return new Promise((resolve) => {
        held[command] = () => resolve(snapshot);
      });
    };
  }, command);
}

async function waitForHeldSnapshot(page: Page, command: RuntimeRead = "get_local_runtime_state") {
  await expect.poll(() => page.evaluate((name) => Boolean((window as unknown as HeldSnapshotWindow).__HELD_SNAPSHOTS__?.[name]), command)).toBe(true);
}

async function releaseSnapshot(page: Page, command: RuntimeRead = "get_local_runtime_state", ...rest: RuntimeRead[]) {
  await page.evaluate(async (reads) => {
    const held = (window as unknown as HeldSnapshotWindow).__HELD_SNAPSHOTS__ ?? {};
    for (const read of reads) {
      const release = held[read];
      if (!release) throw new Error(`No ${read} response is pending`);
      delete held[read];
      release();
    }
    // Allow React to apply a wrongly accepted snapshot before asserting.
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  }, [command, ...rest]);
}

async function switchMode(page: Page, label: "Computer" | "Relay Hosted") {
  await page.locator('.mode-picker > button[aria-haspopup="menu"]').click();
  await page.getByRole("menuitemradio", { name: label, exact: true }).click();
  await expect(label === "Relay Hosted"
    ? page.getByRole("heading", { name: "Sign in to server", exact: true })
    : page.getByRole("heading", { name: "Overview", exact: true })).toBeVisible();
}

for (const mode of ["local"] as const) {
  test(`${mode} saved source is not replaced by an older background snapshot`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    await expect(page.locator(".source-card").filter({ hasText: "Example compatible API" })).toBeVisible();

    await holdNextSnapshot(page);
    await emitTauriEvent(page, "zenith-state-changed", null);
    await waitForHeldSnapshot(page);
    await editSource(page.locator(".source-card"));
    const editor = page.getByRole("dialog", { name: "Edit source", exact: true });
    await editor.getByLabel("Name", { exact: true }).fill("Updated source");
    await editor.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor).toBeHidden();
    await expect(page.locator(".source-card").filter({ hasText: "Updated source" })).toBeVisible();

    await releaseSnapshot(page);
    await expect(page.locator(".source-card").filter({ hasText: "Updated source" })).toBeVisible();
    await expect(page.locator(".source-card").filter({ hasText: "Example compatible API" })).toHaveCount(0);
  });
}

test("Hosted retires live routing polling and returning resumes it", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  const routingReads = () => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "get_local_runtime_order").length);
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await expect.poll(routingReads).toBeGreaterThan(0);
  await switchMode(page, "Relay Hosted");
  const pausedReads = await routingReads();
  await page.clock.fastForward(20_000);
  expect(await routingReads()).toBe(pausedReads);
  await switchMode(page, "Computer");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await expect.poll(routingReads).toBeGreaterThan(pausedReads);
});

test("returning to a mode ignores its previous snapshot", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await holdNextSnapshot(page);
  await emitTauriEvent(page, "zenith-state-changed", null);
  await waitForHeldSnapshot(page);

  await switchMode(page, "Relay Hosted");
  // A native change can happen while another runtime is displayed.
  await page.evaluate(() => (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke("stop_local_gateway"));
  await switchMode(page, "Computer");
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
  await releaseSnapshot(page);
  expect(await page.getByRole("button", { name: "Start API", exact: true }).count()).toBe(1);
  expect(await page.getByRole("button", { name: "Stop API", exact: true }).count()).toBe(0);
});

test("returning from Hosted does not restore completed activity or stale card status", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, accountCount: 1, quotaAvailable: true, usageActive: false });
  await page.goto("/");
  const label = await page.evaluate(async () => {
    const target = window as unknown as HeldSnapshotWindow & { __COMPLETE_HIDDEN_IMAGE__?: () => void };
    const invoke = target.__TAURI_INTERNALS__.invoke.bind(target.__TAURI_INTERNALS__);
    const snapshot = await invoke("get_local_runtime_state") as RuntimeSnapshot;
    const account = snapshot.accounts.find((item) => item.inPool && !item.routeInactive)!;
    account.operationalStatus = "unavailable";
    const candidate: CandidateRuntimeSnapshot = {
      candidateId: account.id, memberKey: `account:${account.id}`, kind: "oauth_account", available: false, capacityWait: true,
      runtimeId: 1, activityRevision: 1, inFlight: 0, activeRequestCount: 1,
      activeModels: [{ model: "gpt-image-2.6-sunburst", requestCount: 1 }],
      dispatches: 0, halfOpen: false, lastUsedAtMs: null, nextRetryAtMs: null,
    };
    snapshot.gateway.routingOrder = [candidate];
    snapshot.gateway.poolRotation = { inventoryRevision: 90, preset: null,
      memberOrder: [`account:${account.id}`], memberStatuses: { [`account:${account.id}`]: "unavailable" } };
    target.__COMPLETE_HIDDEN_IMAGE__ = () => {
      Object.assign(candidate, { available: true, capacityWait: false, runtimeId: 2, activityRevision: 0,
        activeRequestCount: 0, activeModels: [] });
      account.operationalStatus = "rotation";
      snapshot.gateway.poolRotation = { inventoryRevision: 1, preset: null,
        memberOrder: [`account:${account.id}`], memberStatuses: { [`account:${account.id}`]: "rotation" } };
    };
    target.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "get_local_runtime_state") return structuredClone(snapshot);
      if (command === "get_local_runtime_order") return structuredClone({ routingOrder: snapshot.gateway.routingOrder,
        poolRotation: snapshot.gateway.poolRotation });
      return invoke(command, args, options);
    };
    return account.label;
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const card = page.locator(".pool-member-card").filter({ hasText: label });
  await expect(card).toHaveAttribute("data-current", "true");
  await switchMode(page, "Relay Hosted");
  await page.evaluate(() => (window as unknown as { __COMPLETE_HIDDEN_IMAGE__: () => void }).__COMPLETE_HIDDEN_IMAGE__());
  await holdNextSnapshot(page);
  await switchMode(page, "Computer");
  await waitForHeldSnapshot(page);
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await expect(card).toHaveAttribute("data-current", "false");
  await releaseSnapshot(page);
  await expect(card.locator(".relay-status-icon").first()).toHaveAttribute("data-status", "ready");
});

test("saving retires an old background read without blocking later updates", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await holdNextSnapshot(page);
  await emitTauriEvent(page, "zenith-state-changed", null);
  await waitForHeldSnapshot(page);

  await page.getByRole("button", { name: "Stop API", exact: true }).click();
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
  await page.evaluate(() => (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke("start_local_gateway"));
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await releaseSnapshot(page);
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
});

test("a previous mode's pending read cannot block background updates after returning", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await holdNextSnapshot(page);
  await emitTauriEvent(page, "zenith-state-changed", null);
  await waitForHeldSnapshot(page);

  await switchMode(page, "Relay Hosted");
  await switchMode(page, "Computer");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await page.evaluate(() => (window as unknown as HeldSnapshotWindow).__TAURI_INTERNALS__.invoke("stop_local_gateway"));
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
  await releaseSnapshot(page);
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
});


for (const mode of ["local"] as const) {
  test(`${mode} periodic snapshots stay idle when the visible page does not use them`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true });
    await page.clock.install();
    await page.goto("/");
    await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Appearance", exact: true })).toBeVisible();
    const snapshotReads = () => page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string }>;
    }).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "get_local_runtime_state").length);
    const before = await snapshotReads();
    await page.clock.fastForward(60_000);
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    expect(await snapshotReads()).toBe(before);
  });
}
