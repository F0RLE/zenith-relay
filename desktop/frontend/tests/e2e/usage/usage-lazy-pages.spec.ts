import { expect, test, type Page } from "../../support/bun-playwright";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

const history = Array.from({ length: 120 }, (_, index) => ({
  wireApi: "responses" as const, transport: "http" as const, errorCategory: null,
  requestedModel: `synthetic-lazy-${index}`, resolvedModel: `synthetic-lazy-${index}`,
}));

const reads = (page: Page) => page.evaluate(() => (window as unknown as {
  __TAURI_TEST_INVOKES__: Array<{ command: string; args: { includeReport?: boolean; input?: { page?: number; requestId?: string; modelQuery?: string; includeEvents?: boolean; includeFilterOptions?: boolean; includeModels?: boolean; includePoolMembers?: boolean } } }>;
}).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "get_local_usage_page").map(({ args }) => args));

test("a slow page turn keeps the last report and pager together, but never across filters", async ({ page }) => {
  await installTauriMock(page, { locale: "en", usageFilterHistory: history });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  const report = page.locator(".usage-page");
  const rows = report.locator(".usage-request-table tbody tr");
  const current = report.locator(".usage-pagination [aria-current=page]");
  await expect(report).toHaveAttribute("aria-busy", "false");
  await page.evaluate(() => {
    const { __TAURI_INTERNALS__: native } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: { input?: { page?: number } }, options?: unknown) => Promise<unknown> };
    };
    const invoke = native.invoke.bind(native);
    native.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_usage_page" && (args?.input?.page ?? 1) > 1) {
        await new Promise<void>(resolve => window.addEventListener("release-page", () => resolve(), { once: true }));
      }
      return result;
    };
  });
  const turnTo = async (next: number) => {
    const first = await rows.first().textContent();
    await report.getByRole("button", { name: `Page ${next}`, exact: true }).click();
    await expect(report).toHaveAttribute("aria-busy", "true");
    await expect(current).toHaveText(String(next - 1));
    await expect(current).toBeDisabled();
    await expect(rows).toHaveCount(50);
    await expect(rows.first()).toHaveText(first!);
    await expect(report.locator(".usage-request-table-wrap")).toHaveAttribute("inert", "");
    return first!;
  };
  const release = () => page.evaluate(() => { window.dispatchEvent(new Event("release-page")); });
  const first = await turnTo(2);
  await release();
  await expect(current).toHaveText("2");
  await expect(rows.first()).not.toHaveText(first);
  await expect(report).toHaveAttribute("aria-busy", "false");
  // Reopening page 2 could use its ready preview. Page 3 is still cold.
  await turnTo(3);
  await report.locator(".usage-range-menu > button").click();
  await page.getByRole("option", { name: "24 hours", exact: true }).click();
  await expect(rows).toHaveCount(0);
  await release();
  await expect(report).toHaveAttribute("aria-busy", "false");
  await expect(current).not.toHaveText("3");
});

test("only the selected page is retained and other pages reload on navigation", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", usageFilterHistory: history });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(50);
  const requests = page.locator(".usage-overview .usage-metric").filter({ hasText: "Client requests" }).locator("strong");
  await expect(requests).toHaveText("120");
  await expect(page.getByRole("button", { name: "Period statistics", exact: true })).toHaveCount(0);
  const first = await page.locator(".usage-request-table tbody tr").first().textContent();
  const eventReads = async () => (await reads(page)).filter(({ input }) => input?.includeEvents !== false && !input?.requestId);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1]);
  expect((await eventReads())[0]).toMatchObject({ includeReport: true, input: { includeFilterOptions: false, includeModels: false, includePoolMembers: false } });
  await page.clock.fastForward(2_000);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1]);
  await page.locator(".usage-pagination").getByRole("button", { name: "Page 2", exact: true }).click();
  await expect(page.locator(".usage-pagination [aria-current=page]")).toHaveText("2");
  await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(50);
  await expect(requests).toHaveText("120");
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2]);
  await page.clock.fastForward(2_000);
  await page.locator(".usage-pagination").getByRole("button", { name: "Page 1", exact: true }).click();
  await expect(page.locator(".usage-request-table tbody tr").first()).toHaveText(first!);
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1]);
  await page.clock.fastForward(2_000);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1]);
  await page.locator(".usage-pagination").getByRole("button", { name: "Page 2", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1, 2]);
  await page.locator(".usage-pagination").getByRole("button", { name: "Page 3", exact: true }).click();
  await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(20);
  await expect(requests).toHaveText("120");
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1, 2, 3]);
  await page.screenshot({ path: "output/playwright/usage-selected-page.png" });
});

test("totals accompany the selected page while history filter choices wait for explicit intent", async ({ page }) => {
  await installTauriMock(page, { locale: "en", usageFilterHistory: history });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  expect((await reads(page)).filter(({ input }) => input?.includeFilterOptions === true)).toHaveLength(0);
  await page.locator(".usage-model-menu > button").focus();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("option", { name: "synthetic-lazy-119", exact: true })).toBeVisible();
  const choices = (await reads(page)).filter(({ input }) => input?.includeFilterOptions === true);
  expect(choices).toHaveLength(1);
  expect(choices[0]).toMatchObject({ includeReport: false, input: { includeEvents: false, includeModels: false, includePoolMembers: false } });
  const statistics = (await reads(page)).filter(({ includeReport }) => includeReport === true);
  expect(statistics).toHaveLength(1);
  expect(statistics[0]?.input?.includeFilterOptions).toBe(false);
  await page.getByRole("option", { name: "synthetic-lazy-119", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  await expect(page.locator('.usage-request-table tbody td[data-column="model"]')).toHaveText(["synthetic-lazy-119"]);
  const filtered = (await reads(page)).findLast(({ includeReport }) => includeReport === true);
  expect(filtered).toMatchObject({ includeReport: true, input: { modelQuery: "synthetic-lazy-119",
    includeEvents: true, includeModels: false, includePoolMembers: false, includeFilterOptions: false } });
});

test("history changes invalidate cached pages without reading inactive or hidden usage", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", usageFilterHistory: history });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  const eventReads = async () => (await reads(page)).filter(({ input }) => input?.includeEvents !== false && !input?.requestId);
  await page.locator(".usage-pagination").getByRole("button", { name: "Page 2", exact: true }).click();
  await expect(page.locator(".usage-pagination [aria-current=page]")).toHaveText("2");
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2]);
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "pool");
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.clock.fastForward(1_500);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2]);
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1]);
  const visibility = (state: "hidden" | "visible") => page.evaluate((value) => {
    Object.defineProperty(document, "visibilityState", { configurable: true, value });
    document.dispatchEvent(new Event("visibilitychange"));
  }, state);
  // The read on re-entry already includes the write that arrived on Pool.
  await visibility("hidden");
  await visibility("visible");
  await page.clock.fastForward(1_500);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1]);
  await visibility("hidden");
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.clock.fastForward(1_500);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1]);
  await visibility("visible");
  await page.clock.fastForward(1_500);
  await expect.poll(async () => (await eventReads()).map(({ input }) => input?.page)).toEqual([1, 2, 1, 1]);
});

for (const preparing of [false, true]) test(`writes during a ${preparing ? "preparing" : "visible"} report queue a trailing refresh`, async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "en", usageFilterHistory: history });
  await page.addInitScript(() => {
    const target = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __RELEASE_USAGE_PAGE__?: () => void;
    };
    const invoke = target.__TAURI_INTERNALS__.invoke.bind(target.__TAURI_INTERNALS__);
    let hold = true;
    target.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      const input = (args as { input?: { includeEvents?: boolean; requestId?: string } } | undefined)?.input;
      if (command !== "get_local_usage_page" || !hold || input?.includeEvents === false || input?.requestId) return result;
      hold = false;
      return new Promise((resolve) => { target.__RELEASE_USAGE_PAGE__ = () => resolve(result); });
    };
  });
  await page.goto("/");
  if (preparing) {
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "pool");
    await page.clock.pauseAt(new Date(Date.now() + 1_000));
  }
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  const eventReads = async () => (await reads(page)).filter(({ input }) => input?.includeEvents !== false && !input?.requestId);
  await expect.poll(() => page.evaluate(() => typeof (window as unknown as { __RELEASE_USAGE_PAGE__?: () => void }).__RELEASE_USAGE_PAGE__)).toBe("function");
  if (preparing) await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "pool");
  else await page.clock.pauseAt(new Date(Date.now() + 1_000));
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await page.evaluate(() => (window as unknown as { __RELEASE_USAGE_PAGE__: () => void }).__RELEASE_USAGE_PAGE__());
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
  await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(50);
  expect((await eventReads()).map(({ input }) => input?.page)).toEqual([1]);
  await page.clock.fastForward(1_500);
  await expect.poll(async () => (await eventReads()).map(({ input }) => input?.page)).toEqual([1, 1]);
  await expect(page.locator(".usage-page")).toHaveAttribute("aria-busy", "false");
});
