import { expect, test } from "@playwright/test";

test("drag a quota bar, then restore 100% without changing the reported quota", async ({ page }, testInfo) => {
  const requests: string[] = [];
  page.on("request", request => { if (new URL(request.url()).pathname.startsWith("/api/")) requests.push(request.url()); });
  await page.goto("/admin/connections");
  const card = page.getByRole("article", { name: "Code account", exact: true });
  const week = card.getByRole("slider", { name: "Лимит расхода: Неделя" });
  const hours = card.getByRole("slider", { name: /Лимит расхода: 5 часов/ });
  await expect(week).toHaveValue("10000");
  await expect(week).toHaveCSS("opacity", "0");
  await expect(page.getByRole("article", { name: "Text account", exact: true }).getByRole("slider")).toHaveCount(0);
  await week.scrollIntoViewIfNeeded();
  const box = (await week.boundingBox())!;
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + box.width - 2, y);
  await expect(week).toHaveCSS("opacity", "1");
  expect((await week.boundingBox())!.y).toBe(box.y);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.65, y, { steps: 5 });
  await page.mouse.move(box.x + box.width * 0.65, y - 32, { steps: 3 });
  await page.mouse.up();
  const saved = await week.inputValue();
  expect(Number(saved)).toBeGreaterThan(5_000);
  expect(Number(saved)).toBeLessThan(8_000);
  expect(Number(saved) % 100).toBe(0);
  await expect(card.getByRole("meter", { name: /Неделя/ })).toHaveAttribute("aria-valuenow", "58");
  await expect(hours).toHaveValue("10000");
  await expect(card.getByRole("button", { name: "Убрать из пула" })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await card.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("quota-drag.png"), animations: "disabled" });

  const nav = page.locator(".relay-sidebar");
  if (!await nav.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await nav.getByRole("button", { name: "Пул", exact: true }).click();
  await expect(week).toHaveValue(saved);
  await week.press("Home");
  await expect(week).toHaveValue("0");
  await expect(week).toHaveAttribute("aria-valuetext", /Лимит достигнут/);
  await week.press("ArrowRight");
  await expect(week).toHaveValue("100");
  await expect(week).toHaveAttribute("aria-valuetext", /1\s*%/);
  const poolBox = (await week.boundingBox())!;
  const poolY = poolBox.y + poolBox.height / 2;
  await page.mouse.move(poolBox.x + 3, poolY);
  await page.mouse.down();
  await page.mouse.move(poolBox.x + poolBox.width - 2, poolY, { steps: 5 });
  await page.mouse.up();
  await expect(week).toHaveValue("10000");
  await expect(week).toHaveAttribute("aria-valuetext", /Без лимита/);
  await expect(hours).toHaveValue("10000");
  expect(requests).toEqual([]);
});

test("the wheel works only over the bar and a saved cap shares one line with the reset time", async ({ page }) => {
  await page.goto("/admin/connections");
  const card = page.getByRole("article", { name: "Code account", exact: true });
  const week = card.getByRole("slider", { name: "Лимит расхода: Неделя" });
  await card.getByRole("heading").hover();
  await page.mouse.wheel(0, 120);
  await expect(week).toHaveValue("10000");
  await week.scrollIntoViewIfNeeded();
  await week.hover();
  await page.mouse.wheel(0, 120);
  await expect(week).toHaveValue("9900");
  const adjustment = week.locator("../..");
  await expect(adjustment).not.toHaveAttribute("data-editing", "true");
  await expect(week).toHaveValue("9900");
  await expect(week).toHaveAttribute("aria-description", /^Сброс через /);
  await page.mouse.move(0, 0);
  const caption = adjustment.locator(".quota-limit-caption");
  const phase = (at: number) => caption.evaluate((node, time) => {
    for (const animation of node.getAnimations({ subtree: true })) {
      animation.pause();
      animation.currentTime = time;
    }
  }, at);
  await phase(1000);
  const box = await caption.boundingBox();
  const time = caption.locator(".quota-reset-label");
  const cap = caption.locator(".quota-cap-label");
  await expect(cap).toHaveCSS("visibility", "visible");
  await expect(time).toHaveCSS("visibility", "hidden");
  await phase(4500);
  await expect(time).toHaveCSS("visibility", "visible");
  await expect(cap).toHaveCSS("visibility", "hidden");
  expect(await caption.boundingBox()).toEqual(box);
});

test("cancelled pointer and keyboard edits leave the saved limit unchanged", async ({ page }) => {
  await page.goto("/admin/connections");
  const week = page.getByRole("article", { name: "Code account", exact: true })
    .getByRole("slider", { name: "Лимит расхода: Неделя" });
  await week.scrollIntoViewIfNeeded();
  const box = (await week.boundingBox())!;
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + box.width - 2, y);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.65, y);
  await expect(week).not.toHaveValue("10000");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await page.mouse.move(box.x + box.width * 0.35, y);
  await page.mouse.up();
  await expect(week).toHaveValue("10000");

  await week.focus();
  await page.keyboard.down("Home");
  await expect(week).toHaveValue("0");
  await page.keyboard.press("Escape");
  await page.keyboard.up("Home");
  await expect(week).toHaveValue("10000");
  await week.press("Home");
  await expect(week).toHaveValue("0");
});

test.describe("touch", () => {
  test.use({ hasTouch: true });
  test("the inline control stays reachable without hover", async ({ page }) => {
    await page.goto("/admin/connections");
    const card = page.getByRole("article", { name: "Code account", exact: true });
    const hours = card.getByRole("slider", { name: /Лимит расхода: 5 часов/ });
    await expect(hours).toHaveCSS("opacity", "1");
    const box = (await hours.boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(44);
    await hours.tap({ position: { x: Math.floor(box.width * 0.6), y: Math.floor(box.height / 2) } });
    await expect(hours).not.toHaveValue("10000");
    await expect(card.getByRole("slider", { name: "Лимит расхода: Неделя" })).toHaveValue("10000");
    expect(await card.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  });
});
