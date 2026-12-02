import { expect, test, type Page } from "../bun-playwright";
import type { LocalUsagePage } from "../../src/features/relay/api/types";
import { emitTauriEvent, installTauriMock, type MockOptions } from "./tauri-mock";
import { chooseOption } from "./operations/helpers";

const usageReads = (page: Page) => page.evaluate(() => (window as unknown as {
  __TAURI_TEST_INVOKES__: Array<{ command: string }>;
}).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "get_local_usage_page").length);

async function openUsage(page: Page, options: MockOptions = {}) {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", ...options });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  await page.clock.pauseAt(new Date(Date.now() + 1_000));
}

test("unrelated state events and idle time do not reload Usage", async ({ page }) => {
  await openUsage(page);
  const before = await usageReads(page);
  for (let index = 0; index < 5; index += 1) {
    await emitTauriEvent(page, "zenith-state-changed", null);
    await page.clock.fastForward(1_000);
  }
  await page.clock.fastForward(120_000);
  expect(await usageReads(page)).toBe(before);
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
});

test("a burst of history writes refreshes once without locking the displayed report", async ({ page }) => {
  await openUsage(page);
  const before = await usageReads(page);
  await page.evaluate(() => {
    const target = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __RELEASE_USAGE_REFRESH__?: () => void;
      __USAGE_FORMAT_CALLS__?: number;
    };
    target.__USAGE_FORMAT_CALLS__ = 0;
    const descriptor = Object.getOwnPropertyDescriptor(Intl.DateTimeFormat.prototype, "format")!;
    Object.defineProperty(Intl.DateTimeFormat.prototype, "format", {
      ...descriptor,
      get() {
        const format = descriptor.get!.call(this) as (date: Date) => string;
        return (date: Date) => {
          target.__USAGE_FORMAT_CALLS__! += 1;
          return format(date);
        };
      },
    });
    const invoke = target.__TAURI_INTERNALS__.invoke.bind(target.__TAURI_INTERNALS__);
    target.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command !== "get_local_usage_page") return result;
      const updated = structuredClone(result) as { events: Array<{ latencyMs: number }> };
      updated.events[0]!.latencyMs = 16_157;
      return new Promise((resolve) => { target.__RELEASE_USAGE_REFRESH__ = () => resolve(updated); });
    };
  });
  for (let index = 0; index < 8; index += 1) {
    await emitTauriEvent(page, "zenith-usage-recorded", null);
    await emitTauriEvent(page, "zenith-state-changed", null);
  }
  await page.clock.fastForward(500);
  await expect.poll(() => usageReads(page)).toBe(before + 1);
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "More filters", exact: true })).toBeEnabled();
  expect(await page.evaluate(() => (window as unknown as { __USAGE_FORMAT_CALLS__: number }).__USAGE_FORMAT_CALLS__)).toBe(0);
  await page.evaluate(() => (window as unknown as { __RELEASE_USAGE_REFRESH__: () => void }).__RELEASE_USAGE_REFRESH__());
  await expect(page.locator('.usage-request-table td[data-column="timing"]')).toHaveText("128 ms / 16.2 s");
  await page.clock.fastForward(5_000);
  expect(await usageReads(page)).toBe(before + 1);
  const formatted = await page.evaluate(() => (window as unknown as { __USAGE_FORMAT_CALLS__: number }).__USAGE_FORMAT_CALLS__);
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.clock.fastForward(500);
  await expect.poll(() => usageReads(page)).toBe(before + 2);
  await page.evaluate(() => (window as unknown as { __RELEASE_USAGE_REFRESH__: () => void }).__RELEASE_USAGE_REFRESH__());
  await page.clock.runFor(100);
  expect(await page.evaluate(() => (window as unknown as { __USAGE_FORMAT_CALLS__: number }).__USAGE_FORMAT_CALLS__)).toBe(formatted);
});

async function holdNextUsageRead(page: Page, fail = false) {
  await page.evaluate((fail) => {
    const target = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __RELEASE_SLOW_USAGE__?: () => void;
    };
    const invoke = target.__TAURI_INTERNALS__.invoke.bind(target.__TAURI_INTERNALS__);
    let reads = 0;
    target.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command !== "get_local_usage_page") return result;
      reads += 1;
      const updated = structuredClone(result) as { events: Array<{ latencyMs: number }> };
      if (updated.events[0]) updated.events[0].latencyMs = reads === 1 ? 1_000 : 16_157;
      if (reads !== 1) return updated;
      return new Promise((resolve, reject) => {
        target.__RELEASE_SLOW_USAGE__ = () => fail
          ? reject(new Error("Synthetic slow usage failure")) : resolve(updated);
      });
    };
  }, fail);
}

async function releaseSlowUsage(page: Page) {
  await page.evaluate(() => (window as unknown as { __RELEASE_SLOW_USAGE__: () => void }).__RELEASE_SLOW_USAGE__());
}

test("live history keeps an open request steady even when its send leaves the page", async ({ page }) => {
  await page.setViewportSize({ width: 1160, height: 520 });
  const message = "Synthetic provider temporarily unavailable.";
  await openUsage(page, {
    usageUpstreamError: { httpStatus: 503, code: "unavailable", message, redacted: false, truncated: false },
    usageFilterHistory: Array.from({ length: 49 }, (_, index) => ({
      wireApi: "responses", transport: "http", errorCategory: index === 48 ? "upstream_failure" : null,
      ageDays: index / 1440,
    })),
  });
  const table = page.locator(".usage-request-table");
  const selected = table.getByRole("button", { name: "Request details: req_filter_49", exact: true });
  await selected.click();
  const dialog = page.getByRole("dialog", { name: "Request details", exact: true });
  const technical = dialog.locator(".request-technical-details");
  await technical.locator("summary").click();
  await expect(dialog.getByText("req_filter_49", { exact: true })).toBeVisible();
  const original = await dialog.elementHandle();
  const bounds = await dialog.boundingBox();
  const body = dialog.locator(".relay-dialog-body");
  const scroll = await body.evaluate((element) => {
    element.scrollTop = element.scrollHeight;
    return element.scrollTop;
  });
  expect(scroll).toBeGreaterThan(0);
  const expectStableDetails = async () => {
    await expect(dialog.locator(".request-upstream-message pre")).toContainText(message);
    await expect(technical).toHaveAttribute("open");
    await expect(dialog.getByText("req_filter_49", { exact: true })).toBeVisible();
    expect(await dialog.evaluate((element, first) => element === first, original)).toBe(true);
    expect(await dialog.boundingBox()).toEqual(bounds);
    expect(await body.evaluate((element) => element.scrollTop)).toBe(scroll);
  };
  await page.evaluate(() => {
    const target = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __RELEASE_SLOW_USAGE__?: () => void;
    };
    const invoke = target.__TAURI_INTERNALS__.invoke.bind(target.__TAURI_INTERNALS__);
    let arrivals = 0;
    target.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command !== "get_local_usage_page") return result;
      const report = result as LocalUsagePage;
      const latest = report.events[0]!;
      const additional = Array.from({ length: ++arrivals }, (_, index) => ({
        ...latest, id: 100 + index, requestId: `req_arrival_${index + 1}`,
        createdAt: new Date(Date.parse(latest.createdAt) + (index + 1) * 1000).toISOString(),
      }));
      const total = report.total + arrivals;
      const updated = { ...report, total, totalPages: Math.ceil(total / report.pageSize),
        events: [...additional.reverse(), ...report.events].slice(0, report.pageSize) };
      if (arrivals !== 1) return updated;
      return new Promise((resolve) => { target.__RELEASE_SLOW_USAGE__ = () => resolve(updated); });
    };
  });
  const before = await usageReads(page);
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.clock.fastForward(500);
  await expect.poll(() => usageReads(page)).toBe(before + 1);
  await page.clock.runFor(100);
  await expectStableDetails();
  await releaseSlowUsage(page);
  await expect(table.locator("tbody tr")).toHaveCount(50);
  await expect(selected).toHaveCount(1);
  await expectStableDetails();

  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.clock.fastForward(500);
  const newest = table.getByRole("button", { name: "Request details: req_arrival_2", exact: true });
  await expect(newest).toHaveCount(1);
  await expect(selected).toHaveCount(0);
  await expectStableDetails();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await newest.click();
  await expect(dialog.locator(".request-upstream-message")).toHaveCount(0);
  await dialog.locator(".request-technical-details > summary").click();
  await expect(dialog.getByText("req_arrival_2", { exact: true })).toBeVisible();
});

test("returning to Usage shares its pending read instead of starting another", async ({ page }) => {
  await openUsage(page);
  const before = await usageReads(page);
  await holdNextUsageRead(page);
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.clock.fastForward(500);
  await expect.poll(() => usageReads(page)).toBe(before + 1);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Settings", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toBeVisible();
  await page.clock.runFor(100);
  expect(await usageReads(page)).toBe(before + 1);
  await releaseSlowUsage(page);
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  await expect(page.locator('.usage-request-table td[data-column="timing"]')).toHaveText(/128 ms \/ 1(?:\.0)? s/);
  await page.clock.fastForward(5_000);
  expect(await usageReads(page)).toBe(before + 1);
});

for (const fail of [false, true]) {
  test(`writes during a slow report read queue one fresh trailing read after ${fail ? "failure" : "success"}`, async ({ page }) => {
    await openUsage(page);
    const before = await usageReads(page);
    await holdNextUsageRead(page, fail);
    await emitTauriEvent(page, "zenith-usage-recorded", null);
    await page.clock.fastForward(500);
    await expect.poll(() => usageReads(page)).toBe(before + 1);
    for (let index = 0; index < 5; index += 1) {
      await emitTauriEvent(page, "zenith-usage-recorded", null);
      await page.clock.fastForward(500);
    }
    expect(await usageReads(page)).toBe(before + 1);
    await releaseSlowUsage(page);
    await expect.poll(() => usageReads(page)).toBe(before + 2);
    await expect(page.locator('.usage-request-table td[data-column="timing"]')).toHaveText("128 ms / 16.2 s");
    await page.clock.fastForward(5_000);
    expect(await usageReads(page)).toBe(before + 2);
  });
}

for (const destination of ["settings", "filtered usage"] as const) {
  test(`queued history refresh is discarded after switching to ${destination}`, async ({ page }) => {
    await openUsage(page);
    const before = await usageReads(page);
    await holdNextUsageRead(page);
    await emitTauriEvent(page, "zenith-usage-recorded", null);
    await page.clock.fastForward(500);
    await expect.poll(() => usageReads(page)).toBe(before + 1);
    await emitTauriEvent(page, "zenith-usage-recorded", null);
    await page.clock.fastForward(500);
    if (destination === "settings") {
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await expect(page.getByRole("heading", { name: "Settings", exact: true })).toBeVisible();
    } else {
      await chooseOption(page, page, "Status", "success");
      await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "true");
    }
    expect(await usageReads(page)).toBe(before + 1);
    await releaseSlowUsage(page);
    const expectedReads = before + (destination === "filtered usage" ? 2 : 1);
    await expect.poll(() => usageReads(page)).toBe(expectedReads);
    if (destination === "filtered usage") {
      await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
    }
    await page.clock.fastForward(5_000);
    expect(await usageReads(page)).toBe(expectedReads);
  });
}
