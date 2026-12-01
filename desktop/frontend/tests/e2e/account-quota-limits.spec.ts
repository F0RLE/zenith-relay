import { expect, test, type Page } from "../bun-playwright";
import { installTauriMock } from "./tauri-mock";

const quotaLimitCommand = "update_local_account_quota_limit";

function quotaWrites(page: Page) {
  return page.evaluate(command => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input: unknown } }>;
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === command).map(call => call.args.input), quotaLimitCommand);
}

test("drag directly on a quota bar, keep the other window and remove the saved limit at 100%", async ({ page }, testInfo) => {
  await installTauriMock(page, { accountOAuthClientKind: "excel_bps", accountQuotaLimitControls: true, locale: "ru" });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const card = page.locator(".account-card").first();
  const week = card.getByRole("slider", { name: "Лимит расхода: Неделя" });
  const hours = card.getByRole("slider", { name: "Лимит расхода: 5 часов" });
  await expect(hours).toHaveValue("10000"); // A reported zero is still a counter.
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
  expect(Number(value) % 10).toBe(0);
  expect(await quotaWrites(page)).toEqual([]);
  await expect(card.locator(".quota-meter-heading strong")).toHaveText(["0%", "64%"]);
  await page.screenshot({ path: testInfo.outputPath("desktop-quota-light.png"), animations: "disabled" });
  await page.mouse.move(box.x + box.width * 0.65, y - 26);
  await page.mouse.up();
  await expect.poll(() => quotaWrites(page)).toEqual([
    { accountId: "account_synthetic", window: "week", basisPoints: Number(value), expectedBasisPoints: 10_000 },
  ]);
  await expect(week).not.toHaveAttribute("aria-disabled", "true");
  await expect(week).toHaveValue(value);
  await expect(hours).toHaveValue("10000");
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await page.getByRole("button", { name: "Пул", exact: true }).click();
  const member = page.locator(".pool-member-card[data-member-label='Personal Plus']");
  const poolWeek = member.getByRole("slider", { name: "Лимит расхода: Неделя" });
  await expect(poolWeek).toHaveValue(value);
  await poolWeek.press("Home");
  await expect(poolWeek).toHaveValue("0");
  await expect(poolWeek).toHaveAttribute("aria-valuetext", /достигнут/);
  await expect(poolWeek).not.toHaveAttribute("aria-disabled", "true");
  await poolWeek.press("ArrowRight");
  await expect(poolWeek).toHaveValue("10");
  await expect(poolWeek).toHaveAttribute("aria-valuetext", /0,1/);
  await expect(poolWeek).not.toHaveAttribute("aria-disabled", "true");
  await page.screenshot({ path: testInfo.outputPath("desktop-quota-pool.png"), animations: "disabled" });
  const end = (await poolWeek.boundingBox())!;
  await page.mouse.move(end.x + 4, end.y + end.height / 2);
  await page.mouse.down();
  await page.mouse.move(end.x + end.width - 2, end.y + end.height / 2, { steps: 10 });
  await page.mouse.up();
  await expect.poll(async () => (await quotaWrites(page)).at(-1)).toEqual({
    accountId: "account_synthetic", window: "week", basisPoints: 10_000, expectedBasisPoints: 10,
  });
  await expect(poolWeek).toHaveValue("10000");
  await expect(poolWeek).toHaveAttribute("aria-valuetext", /Без доп\. лимита/);
});

test("cancellation never saves and a failed save restores the previous value", async ({ page }) => {
  await installTauriMock(page, { accountOAuthClientKind: "excel_bps", accountQuotaLimitControls: true, accountQuotaLimitSaveError: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const week = page.getByRole("slider", { name: "Usage limit: Week" });
  const box = (await week.boundingBox())!;
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + box.width - 2, y);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.55, y);
  await expect(week).not.toHaveValue("10000");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(week).toHaveValue("10000");
  await page.mouse.move(box.x + box.width * 0.35, y);
  await page.mouse.up();
  await expect(week).toHaveValue("10000");
  expect(await quotaWrites(page)).toEqual([]);
  await week.press("Home");
  await expect.poll(() => quotaWrites(page)).toHaveLength(1);
  await expect(week).not.toHaveAttribute("aria-disabled", "true");
  await expect(week).toHaveValue("10000");
});

for (const [kind, label] of [["excel_bps", "Excel / BPS"], ["codex", "Codex"]] as const) {
  test(`SIWC can edit its own limit on linked ${label} quota`, async ({ page }, testInfo) => {
    await installTauriMock(page, {
      accountRouteKinds: ["siwc", kind], accountRoutesGrouped: true, quotaAvailable: true,
      accountQuotaLimitControls: true, supplementalQuota: true, usageActive: false,
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const card = page.locator(".account-card").first();
    const routePicker = card.locator(".account-route-selector > button");
    const week = card.getByRole("slider", { name: "Usage limit: Weekly", exact: true });
    const hours = card.getByRole("slider", { name: "Usage limit: 5 hours", exact: true });
    await expect(card.getByRole("slider")).toHaveCount(2); // No controls on supplemental windows.
    await expect(week.locator("../..").locator("strong")).toHaveText("64%");
    await expect(hours.locator("../..").locator("strong")).toHaveText("72%");
    const box = (await week.boundingBox())!;
    const y = box.y + box.height / 2;
    await page.mouse.move(box.x + box.width - 2, y);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.55, y, { steps: 7 });
    const value = await week.inputValue();
    expect(Number(value)).toBeLessThan(10_000);
    expect(Number(value) % 10).toBe(0);
    await page.mouse.up();
    await expect.poll(() => quotaWrites(page)).toEqual([{
      accountId: "account_synthetic_1", window: "week", basisPoints: Number(value),
      expectedBasisPoints: 10_000, expectedQuotaSourceAccountId: "account_synthetic_2",
    }]);
    await expect(week).not.toHaveAttribute("aria-disabled", "true");
    await expect(week).toHaveValue(value);
    await expect(hours).toHaveValue("10000");
    await expect(routePicker).toHaveText("SIWC");
    await card.screenshot({ path: testInfo.outputPath("siwc-quota-limit.png"), animations: "disabled" });

    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator(".pool-member-card").getByRole("slider", { name: "Usage limit: Weekly" })).toHaveValue(value);
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await routePicker.click();
    await page.getByRole("option", { name: label, exact: true }).click();
    await expect(week).toHaveValue("10000");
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
    const week = page.getByRole("slider", { name: "Usage limit: Weekly", exact: true });
    await week.press("Home");
    await expect(week).not.toHaveAttribute("aria-disabled", "true");
    await expect(week).toHaveValue("0");
    await page.clock.fastForward(21 * 60_000);
    await expect(page.getByRole("slider", { name: "Usage limit: 5 hours", exact: true })).toHaveCount(0);
    await expect(week).toHaveAttribute("aria-valuetext", /Waiting for quota data/);
    await week.press("End");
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
    const hours = card.getByRole("slider", { name: "Usage limit: 5 hours" });
    await expect(hours).toHaveCSS("opacity", "1");
    const box = (await hours.boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(44);
    await hours.tap({ position: { x: Math.floor(box.width * 0.61), y: Math.floor(box.height / 2) } });
    await expect.poll(() => quotaWrites(page)).toHaveLength(1);
    await expect(hours).not.toHaveValue("10000");
    await expect(card.getByRole("slider", { name: "Usage limit: Week" })).toHaveValue("10000");
    expect(await card.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("desktop-quota-dark.png"), animations: "disabled" });
  });
});
