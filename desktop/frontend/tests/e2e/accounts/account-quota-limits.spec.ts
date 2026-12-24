import { expect, test, type Page } from "../../support/bun-playwright";
import { checkPassiveWheel, checkQuotaKeyboard, dragQuotaToMaximum } from "@shared/test-fixtures/quotaLimit";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";
import type { RuntimeSnapshot } from "@/features/relay/api/types";

const quotaLimitCommand = "update_local_account_quota_limit";

function quotaWrites(page: Page) {
  return page.evaluate(command => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input: unknown } }>;
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === command).map(call => call.args.input), quotaLimitCommand);
}

test("a quota bar ignores quick clicks and cannot start a drag from an early press", async ({ page }) => {
  const now = Date.now();
  await page.clock.install({ time: now });
  await installTauriMock(page, { accountQuotaLimitControls: true, quotaAvailable: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const week = page.getByRole("slider", { name: "Quota to keep: Weekly", exact: true });
  await week.scrollIntoViewIfNeeded();
  const box = (await week.boundingBox())!;
  const x = box.x + box.width * 0.6;
  const y = box.y + box.height / 2;
  await page.clock.pauseAt(now + 60_000);

  await page.mouse.move(x, y);
  await page.clock.runFor(200);
  await page.mouse.click(x, y);
  await expect(week).toHaveCSS("opacity", "0");
  await expect(week).toHaveValue("0");
  await page.mouse.move(1, 1);
  await page.clock.runFor(400);
  await expect(week).toHaveCSS("opacity", "0");

  await page.mouse.move(x, y);
  await page.clock.runFor(200);
  await page.mouse.down();
  await page.clock.runFor(150);
  await expect(week).toHaveCSS("opacity", "1");
  await page.mouse.move(box.x + box.width * 0.4, y);
  await page.mouse.up();
  await expect(week).toHaveValue("0");
  expect(await quotaWrites(page)).toEqual([]);

  await page.clock.resume();
  await page.mouse.click(x, y);
  await expect.poll(() => quotaWrites(page)).toHaveLength(1);
  await expect(week).not.toHaveValue("0");
  await page.mouse.move(1, 1);
  await expect(week).toHaveCSS("opacity", "0");
});

test("drag a reserve on a quota bar, keep the other window and remove the limit at 0%", async ({ page }, testInfo) => {
  await installTauriMock(page, { accountOAuthClientKind: "excel_bps", accountQuotaLimitControls: true, locale: "ru" });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const card = page.locator(".account-card").first();
  const week = card.getByRole("slider", { name: "Оставить квоту: Неделя" });
  const hours = card.getByRole("slider", { name: "Оставить квоту: 5 часов" });
  await expect(hours).toHaveValue("0"); // A reported zero is still a counter.
  await expect(week).toHaveCSS("opacity", "0");
  await week.scrollIntoViewIfNeeded();
  const box = (await week.boundingBox())!;
  const y = box.y + box.height / 2;
  const track = (await week.locator("..").locator(".quota-track").boundingBox())!;
  expect(y).toBeCloseTo(track.y + track.height / 2, 0);
  await page.mouse.move(box.x + box.width - 2, y);
  await expect(week).toHaveCSS("opacity", "1");
  expect(await week.boundingBox()).toEqual(box);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.65, y, { steps: 7 });
  const value = await week.inputValue();
  expect(Number(value)).toBeGreaterThan(5_000);
  expect(Number(value)).toBeLessThan(8_000);
  expect(Number(value) % 100).toBe(0);
  expect(await quotaWrites(page)).toEqual([]);
  await expect(card.locator(".quota-meter-heading strong")).toHaveText(["0%", "64%"]);
  await page.screenshot({ path: testInfo.outputPath("desktop-quota-light.png"), animations: "disabled" });
  await page.mouse.move(box.x + box.width * 0.65, y - 26);
  await page.mouse.up();
  await expect.poll(() => quotaWrites(page)).toEqual([
    { accountId: "account_synthetic", window: "week", basisPoints: 10_000 - Number(value), expectedBasisPoints: 10_000 },
  ]);
  await expect(week).not.toHaveAttribute("aria-disabled", "true");
  await expect(week).toHaveValue(value);
  await expect(hours).toHaveValue("0");
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await page.getByRole("button", { name: "Пул", exact: true }).click();
  const member = page.locator(".pool-member-card[data-member-label='Personal Plus']");
  const poolWeek = member.getByRole("slider", { name: "Оставить квоту: Неделя" });
  await checkPassiveWheel(poolWeek, expect);
  await checkQuotaKeyboard(poolWeek, value, { atZero: /Без доп\. лимита/, onePercent: /Оставить 1%/ }, expect);
  await expect(member.locator(".quota-cap-label")).toContainText(["Оставить 1%"]);
  await page.screenshot({ path: testInfo.outputPath("desktop-quota-pool.png"), animations: "disabled" });
  await dragQuotaToMaximum(poolWeek, /Достигнут лимит.*100%/, expect);
  await expect(poolWeek).not.toHaveAttribute("aria-disabled", "true");
  await poolWeek.press("Home");
  await expect.poll(async () => (await quotaWrites(page)).at(-1)).toEqual({
    accountId: "account_synthetic", window: "week", basisPoints: 10_000, expectedBasisPoints: 0,
  });
});

test("SIWC shows the prior reserve and saves 33% remaining as a 67% weekly spend cap", async ({ page }, testInfo) => {
  await installTauriMock(page, {
    locale: "ru", theme: "dark", usageActive: false, quotaAvailable: true,
    accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true,
    accountQuotaLimitControls: true, accountQuotaLimits: { five_hours: 5100, week: 3300 },
  });
  await page.addInitScript(() => {
    const native = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, ...args: unknown[]) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    let waiting = true;
    native.invoke = async (command, ...args) => {
      const result = await invoke(command, ...args);
      if (command === "update_local_account_quota_limit") waiting = false;
      if (command === "get_local_runtime_state" || command === "get_local_runtime_order") {
        const snapshot = result as RuntimeSnapshot;
        const order = command === "get_local_runtime_state" ? snapshot.gateway : result as RuntimeSnapshot["gateway"];
        const candidate = order.routingOrder?.find(item => item.candidateId === "account_synthetic_1");
        if (candidate) Object.assign(candidate, { available: !waiting, quotaWait: waiting });
        if (command === "get_local_runtime_state") {
          const reader = snapshot.accounts.find(item => item.oauthClientKind === "excel_bps")!;
          reader.quota.primary!.availableBasisPoints = 8000;
          reader.quota.secondary!.availableBasisPoints = 6500;
        }
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const card = page.locator(".account-card").first();
  const week = card.getByRole("slider", { name: "Оставить квоту: Неделя" });
  await expect(card.locator(".quota-meter strong")).toHaveText(["80%", "65%"]);
  await expect(card.locator(".quota-cap-label")).toHaveText(["Оставить 49%", "Оставить 67%"]);
  await expect(card.locator(".account-kind-icon")).toHaveAttribute("aria-label", /Достигнут лимит/);
  await expect(week).toHaveValue("6700");
  expect(await quotaWrites(page)).toEqual([]);
  await week.focus();
  for (let i = 0; i < 34; i++) await page.keyboard.down("ArrowLeft");
  await page.keyboard.up("ArrowLeft");
  await expect.poll(() => quotaWrites(page)).toEqual([{
    accountId: "account_synthetic_1", window: "week", basisPoints: 6700,
    expectedBasisPoints: 3300, expectedQuotaSourceAccountId: "account_synthetic_2",
  }]);
  await page.getByRole("button", { name: "Пул", exact: true }).click();
  const member = page.locator('.pool-member-card[data-member-kind="account"]');
  await expect(member.locator(".pool-member-kind-icon")).not.toHaveAttribute("aria-label", /Достигнут лимит|Ожидает квоту/);
  const saved = member.getByRole("slider", { name: "Оставить квоту: Неделя" });
  await expect(saved).toHaveValue("3300");
  await expect(saved).toHaveAttribute("aria-valuetext", "Оставить 33%");
  await member.getByRole("slider", { name: "Оставить квоту: 5 часов" }).press("Tab");
  await expect(saved).toBeFocused();
  await expect(saved.locator("../..").locator(".quota-cap-label")).toBeVisible();
  await member.screenshot({ path: testInfo.outputPath("weekly-reserve.png"), animations: "disabled" });
});

test("wheel edits whole percentages in one write and preserves the exact prior limit", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { accountQuotaLimitControls: true, accountQuotaLimits: { week: 5_230 } });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const week = page.getByRole("slider", { name: "Quota to keep: Weekly", exact: true });
  await expect(week).toHaveValue("4800");
  await expect(week).toHaveAttribute("aria-valuetext", /47\.7\s*%/);
  const scroll = (events: WheelEventInit[]) => week.evaluate((input, options) => options.map(init =>
    input.dispatchEvent(new WheelEvent("wheel", { bubbles: true, cancelable: true, ...init }))), events);
  expect(await scroll([{ deltaY: -120 }])).toEqual([true]);
  await expect(week).toHaveValue("4800");
  await checkPassiveWheel(week, expect);
  await week.focus();
  expect(await quotaWrites(page)).toEqual([]);
  const handled = await scroll([{ deltaY: -120, ctrlKey: true }, { deltaX: 120 },
    ...Array.from({ length: 3 }, () => ({ deltaY: -120 }))]);
  expect(handled).toEqual([true, true, false, false, false]);
  await expect(week).toHaveValue("5100");
  expect(await quotaWrites(page)).toEqual([]);
  await page.clock.fastForward(300);
  await expect.poll(() => quotaWrites(page)).toEqual([
    { accountId: "account_synthetic", window: "week", basisPoints: 4900, expectedBasisPoints: 5230 },
  ]);
});

test("the cap and countdown share a fixed line and a provider reset does not clear the cap", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { accountQuotaLimitControls: true, accountQuotaLimits: { five_hours: 5_500 }, quotaAvailable: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const slider = page.getByRole("slider", { name: "Quota to keep: 5 hours" });
  await expect(slider).toHaveValue("4500");
  const caption = slider.locator("../..").locator(".quota-limit-caption");
  const reset = caption.locator(".quota-reset-label");
  const cap = caption.locator(".quota-cap-label");
  const showAt = (at: number) => caption.evaluate((node, time) => {
    for (const animation of node.getAnimations({ subtree: true })) {
      animation.pause();
      animation.currentTime = time;
    }
  }, at);
  await showAt(1000);
  const box = await caption.boundingBox();
  await expect(cap).toHaveCSS("visibility", "visible");
  await expect(reset).toHaveCSS("visibility", "hidden");
  await showAt(4500);
  await expect(reset).toHaveCSS("visibility", "visible");
  await expect(cap).toHaveCSS("visibility", "hidden");
  expect(await caption.boundingBox()).toEqual(box);
  await showAt(9000);
  await expect(cap).toHaveCSS("visibility", "visible");
  const previous = await reset.textContent();
  await page.clock.fastForward(61_000);
  await expect(reset).not.toHaveText(previous!);
  await expect(slider).toHaveAttribute("aria-description", /Resets/);
  await page.clock.fastForward(90 * 60_000);
  await expect(reset).toHaveText("Awaiting refresh");
  await expect(slider).toHaveAttribute("aria-description", "Awaiting refresh");
  await expect(slider).toHaveValue("4500");
  expect(await quotaWrites(page)).toEqual([]);
});

for (const surface of ["Connections", "Pool"] as const) {
  test(`${surface} keeps a held slider in place while runtime updates reorder its cards`, async ({ page }) => {
    await installTauriMock(page, { accountCount: 2, accountQuotaLimitControls: true, quotaAvailable: true, usageActive: false });
    await page.goto("/");
    await page.evaluate(() => {
      type Order = Pick<RuntimeSnapshot["gateway"], "routingOrder" | "poolRotation">;
      const browser = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
        __REORDER_QUOTA_CARDS__: () => void;
      };
      const native = browser.__TAURI_INTERNALS__;
      const invoke = native.invoke.bind(native);
      let reordered = false;
      browser.__REORDER_QUOTA_CARDS__ = () => { reordered = true; };
      function reorder(order: Order) {
        order.routingOrder?.reverse();
        order.poolRotation?.memberOrder.reverse();
      }
      native.invoke = async (command, args, options) => {
        const result = await invoke(command, args, options);
        if (!reordered) return result;
        if (command === "get_local_runtime_order") reorder(result as Order);
        if (command === "get_local_runtime_state") {
          const snapshot = result as RuntimeSnapshot;
          reorder(snapshot.gateway);
          snapshot.accounts.find(account => account.id === "account_synthetic")!.quota.secondary!.availableBasisPoints = 5900;
        }
        return result;
      };
    });
    await page.getByRole("button", { name: surface, exact: true }).click();
    const cards = page.locator(surface === "Pool" ? ".pool-member-card[data-member-kind='account']" : ".account-card");
    const card = cards.filter({ hasText: "Personal Plus" });
    const week = card.getByRole("slider", { name: "Quota to keep: Weekly", exact: true });
    await expect(cards.first()).toContainText("Personal Plus");
    await week.scrollIntoViewIfNeeded();
    const box = (await week.boundingBox())!;
    const y = box.y + box.height / 2;
    await page.mouse.move(box.x + box.width - 2, y);
    await expect(week).toHaveCSS("cursor", "ew-resize");
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.55, y, { steps: 5 });
    const draft = await week.inputValue();
    expect(draft).not.toBe("0");

    await page.evaluate(() => (window as unknown as { __REORDER_QUOTA_CARDS__: () => void }).__REORDER_QUOTA_CARDS__());
    await emitTauriEvent(page, "zenith-state-changed", null);
    await expect(week.locator("../..").locator("strong")).toHaveText("59%");
    await expect(cards.first()).toContainText("Personal Plus");
    expect(await week.boundingBox()).toEqual(box);
    await expect(week).toHaveValue(draft);
    expect(await quotaWrites(page)).toEqual([]);

    if (surface === "Pool") await page.keyboard.press("Escape");
    await page.mouse.up();
    await expect(cards.first()).toContainText("Business Workspace");
    await expect(week).toHaveValue(surface === "Pool" ? "0" : draft);
    await expect.poll(() => quotaWrites(page)).toEqual(surface === "Pool" ? [] : [
      { accountId: "account_synthetic", window: "week", basisPoints: 10_000 - Number(draft), expectedBasisPoints: 10_000 },
    ]);
  });
}

test("cancellation never saves and a failed save restores the previous value", async ({ page }) => {
  await installTauriMock(page, { accountOAuthClientKind: "excel_bps", accountQuotaLimitControls: true, accountQuotaLimitSaveError: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const week = page.getByRole("slider", { name: "Quota to keep: Week" });
  const box = (await week.boundingBox())!;
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + box.width - 2, y);
  await expect(week).toHaveCSS("cursor", "ew-resize");
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.55, y);
  await expect(week).not.toHaveValue("0");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(week).toHaveValue("0");
  await page.mouse.move(box.x + box.width * 0.35, y);
  await page.mouse.up();
  await expect(week).toHaveValue("0");
  expect(await quotaWrites(page)).toEqual([]);
  await week.press("End");
  await expect.poll(() => quotaWrites(page)).toHaveLength(1);
  await expect(week).not.toHaveAttribute("aria-disabled", "true");
  await expect(week).toHaveValue("0");
});

for (const [kind, label] of [["excel_bps", "Excel"], ["codex", "Codex"]] as const) {
  test(`SIWC can edit its own limit on linked ${label} quota`, async ({ page }, testInfo) => {
    await installTauriMock(page, {
      accountRouteKinds: ["siwc", kind], accountRoutesGrouped: true, quotaAvailable: true,
      accountQuotaLimitControls: true, supplementalQuota: true, usageActive: false,
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const card = page.locator(".account-card").first();
    const routePicker = card.locator(".account-route-selector > button");
    const week = card.getByRole("slider", { name: "Quota to keep: Weekly", exact: true });
    const hours = card.getByRole("slider", { name: "Quota to keep: 5 hours", exact: true });
    await expect(card.getByRole("slider")).toHaveCount(2); // No controls on supplemental windows.
    await expect(week.locator("../..").locator("strong")).toHaveText("64%");
    await expect(hours.locator("../..").locator("strong")).toHaveText("72%");
    const box = (await week.boundingBox())!;
    const y = box.y + box.height / 2;
    await page.mouse.move(box.x + box.width - 2, y);
    await expect(week).toHaveCSS("cursor", "ew-resize");
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.55, y, { steps: 7 });
    const value = await week.inputValue();
    expect(Number(value)).toBeLessThan(10_000);
    expect(Number(value) % 100).toBe(0);
    await page.mouse.up();
    await expect.poll(() => quotaWrites(page)).toEqual([{
      accountId: "account_synthetic_1", window: "week", basisPoints: 10_000 - Number(value),
      expectedBasisPoints: 10_000, expectedQuotaSourceAccountId: "account_synthetic_2",
    }]);
    await expect(week).not.toHaveAttribute("aria-disabled", "true");
    await expect(week).toHaveValue(value);
    await expect(hours).toHaveValue("0");
    await expect(routePicker).toHaveText("SIWC");
    await card.screenshot({ path: testInfo.outputPath("siwc-quota-limit.png"), animations: "disabled" });

    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator(".pool-member-card").getByRole("slider", { name: "Quota to keep: Weekly" })).toHaveValue(value);
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await routePicker.click();
    await page.getByRole("option", { name: label, exact: true }).click();
    await expect(week).toHaveValue("0");
    await routePicker.click();
    await page.getByRole("option", { name: "SIWC", exact: true }).click();
    await expect(week).toHaveValue(value);
  });
}

for (const linked of [false, true]) {
  test(`an expired ${linked ? "linked SIWC" : "own"} reading stops new limits but allows removing a saved limit`, async ({ page }) => {
    await page.clock.install({ time: new Date("2026-10-21T12:00:00Z") });
    await installTauriMock(page, {
      accountQuotaLimitControls: true,
      ...(linked ? { accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true }
        : { accountOAuthClientKind: "excel_bps" }),
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const week = page.getByRole("slider", { name: "Quota to keep: Weekly", exact: true });
    await week.press("End");
    await expect(week).not.toHaveAttribute("aria-disabled", "true");
    await expect(week).toHaveValue("10000");
    await page.clock.fastForward(21 * 60_000);
    await expect(page.getByRole("slider", { name: "Quota to keep: 5 hours", exact: true })).toHaveCount(0);
    await expect(week).toHaveAttribute("aria-valuetext", /Waiting for quota data/);
    await week.press("Home");
    await expect(week).toHaveCount(0);
    await expect.poll(async () => (await quotaWrites(page)).at(-1)).toEqual({
      accountId: linked ? "account_synthetic_1" : "account_synthetic",
      window: "week", basisPoints: 10_000, expectedBasisPoints: 0,
    });
  });
}

test.describe("touch", () => {
  test.use({ hasTouch: true, viewport: { width: 640, height: 760 } });

  test("quota editing is visible and fits a compact dark card", async ({ page }, testInfo) => {
    await installTauriMock(page, { accountOAuthClientKind: "excel_bps", accountQuotaLimitControls: true, theme: "dark" });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const card = page.locator(".account-card").first();
    const hours = card.getByRole("slider", { name: "Quota to keep: 5 hours" });
    await expect(hours).toHaveCSS("opacity", "1");
    const box = (await hours.boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(44);
    await hours.tap({ position: { x: Math.floor(box.width * 0.61), y: Math.floor(box.height / 2) } });
    await expect.poll(() => quotaWrites(page)).toHaveLength(1);
    await expect(hours).not.toHaveValue("0");
    await expect(card.getByRole("slider", { name: "Quota to keep: Week" })).toHaveValue("0");
    expect(await card.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("desktop-quota-dark.png"), animations: "disabled" });
  });
});
