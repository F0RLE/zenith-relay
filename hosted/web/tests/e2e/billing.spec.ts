import { expect, test } from "@playwright/test";

test("inline presets and custom input do not credit the wallet before submission", async ({ page }, testInfo) => {
  await page.goto("/app/billing");
  const amount = page.getByRole("spinbutton", { name: "Сумма, USD", exact: true });
  await expect(page.getByText(/Зарезервировано под запросы/)).toHaveCount(0);
  await expect(page.locator(".balance-panel > p")).toHaveCount(0);
  await expect(amount).toHaveCSS("appearance", "textfield");
  await expect(amount).toHaveAttribute("min", "1");
  await expect(amount).toHaveAttribute("max", "1000");
  await expect(amount).toHaveAttribute("step", "1");
  const presets = [5, 10, 25, 50, 100, 200];
  const chips = page.locator(".topup-presets button");
  await expect(chips).toHaveText(presets.map(n => `$${n}`));
  expect(await chips.evaluateAll(buttons => buttons.map(b => (b as HTMLElement).offsetTop)
    .map((y, _, ys) => y === ys[0]))).toEqual([true, true, true, false, false, false]);
  for (const preset of presets) {
    const button = page.getByRole("button", { name: `$${preset}`, exact: true });
    await button.click();
    await expect(amount).toHaveValue(String(preset));
    await expect(button).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByRole("button", { name: `Пополнить на $${preset}`, exact: true })).toBeEnabled();
    await expect(page.locator('.topup-presets [aria-pressed="true"]')).toHaveCount(1);
  }
  for (const value of ["1", "2", "3", "4", "1000"]) {
    await amount.fill(value);
    await expect(page.getByRole("button", { name: /^Пополнить на \$/ })).toBeEnabled();
  }
  await amount.fill("37");
  await amount.press("ArrowUp");
  await expect(amount).toHaveValue("38");
  await amount.press("ArrowDown");
  await expect(amount).toHaveValue("37");
  await expect(page.locator('.topup-presets [aria-pressed="true"]')).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const form = page.getByRole("form", { name: "Пополнение баланса", exact: true });
  await expect(page.getByText("Демо-пополнение, без списания денег.", { exact: true })).toHaveCount(0);
  await expect(page.getByText("Списания по запросам и API-ключам — во вкладке «Использование».", { exact: true })).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "История платежей", exact: true })).toBeVisible();
  await expect(form).not.toHaveAttribute("aria-describedby");
  expect(await form.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  const balanceCard = page.locator(".billing-layout .balance-panel");
  const amountBounds = (await amount.boundingBox())!;
  const caption = (await balanceCard.getByText("Доступный баланс", { exact: true }).boundingBox())!;
  const value = (await balanceCard.getByText("$42,80", { exact: true }).boundingBox())!;
  expect(caption.x).toBeCloseTo(amountBounds.x, 0);
  expect(value.x).toBeGreaterThan(caption.x + caption.width);
  expect(value.x + value.width).toBeCloseTo(amountBounds.x + amountBounds.width, 0);
  expect(value.y + value.height / 2).toBeCloseTo(caption.y + caption.height / 2, 0);
  const prefix = (await form.locator(".topup-amount-input > span").boundingBox())!;
  const textStart = await amount.evaluate(el => el.getBoundingClientRect().x + parseFloat(getComputedStyle(el).paddingInlineStart));
  expect(prefix.x + prefix.width).toBeLessThan(textStart);
  const methodLabel = (await form.getByText("Способ оплаты", { exact: true }).boundingBox())!;
  const method = form.getByRole("combobox", { name: "Способ оплаты", exact: true });
  const methodBounds = (await method.boundingBox())!;
  expect(methodBounds.y).toBeGreaterThan(methodLabel.y + methodLabel.height);
  expect(methodBounds.x).toBeCloseTo(amountBounds.x, 0);
  expect(methodBounds.width).toBeCloseTo(amountBounds.width, 0);
  expect(methodBounds.height).toBeCloseTo(amountBounds.height, 0);
  expect(await method.getByText("Банковская карта", { exact: true }).evaluate(el => {
    const text = document.createRange();
    text.selectNodeContents(el);
    return text.getClientRects().length;
  })).toBe(1);
  const balance = (await balanceCard.boundingBox())!;
  const history = (await page.locator(".billing-layout .payment-panel").boundingBox())!;
  if (history.x > balance.x + balance.width) {
    expect(Math.abs(balance.y - history.y)).toBeLessThan(1);
  } else {
    expect(history.y).toBeGreaterThanOrEqual(balance.y + balance.height);
  }
  await amount.hover();
  await expect(amount).toBeFocused();
  await page.locator(".balance-panel").screenshot({ path: testInfo.outputPath("balance-card-no-reserve-or-spinners.png") });
  await page.screenshot({ path: testInfo.outputPath("inline-topup.png"), fullPage: true });
});

for (const method of ["Банковская карта", "Криптовалюта", "Банковский перевод"]) test(`inline ${method} selection records only a local demo credit`, async ({ page }) => {
  const apiCalls: string[] = [];
  page.on("request", request => { if (["fetch", "xhr"].includes(request.resourceType())) apiCalls.push(request.url()); });
  await page.goto("/app/billing");
  const methodMenu = page.getByRole("combobox", { name: "Способ оплаты", exact: true });
  await methodMenu.click();
  await page.getByRole("option", { name: method, exact: true }).click();
  await expect(methodMenu).toHaveText(method);
  expect(await methodMenu.locator(".option-value").evaluate(element =>
    element.scrollWidth <= element.clientWidth && element.scrollHeight <= element.clientHeight
  )).toBe(true);
  await page.getByRole("spinbutton", { name: "Сумма, USD", exact: true }).fill("37");
  const panel = page.locator(".balance-panel");
  const confirmation = panel.locator(".topup-confirmation > span");
  await panel.getByRole("button", { name: "Пополнить на $37", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(confirmation).toHaveText("+$37,00");
  await expect(panel.getByRole("status")).toHaveText("Пополнение на $37,00 зачислено.");
  await expect(panel.locator(":scope > div")).toHaveAttribute("inert", "");
  const card = (await panel.boundingBox())!;
  const center = (await confirmation.boundingBox())!;
  expect(Math.abs(card.x + card.width / 2 - center.x - center.width / 2)).toBeLessThan(1);
  expect(Math.abs(card.y + card.height / 2 - center.y - center.height / 2)).toBeLessThan(1);
  await expect(page.getByRole("button", { name: "Баланс: 79,80 USD", exact: true })).toBeVisible();
  await expect(confirmation).toHaveCount(0);
  expect(await panel.boundingBox()).toEqual(card);
  await expect(panel.getByRole("button", { name: "Пополнить", exact: true })).toBeDisabled();
  await expect(page.getByRole("spinbutton", { name: "Сумма, USD", exact: true })).toHaveValue("");
  const operations = page.getByRole("region", { name: "Платёжные операции", exact: true });
  await expect(operations.locator("tbody tr")).toHaveCount(4);
  const credit = operations.locator("tbody tr").first();
  await expect(credit.getByRole("cell", { name: "Зачислено", exact: true })).toBeVisible();
  await expect(credit.getByRole("cell", { name: "+$37,00", exact: true })).toBeVisible();
  await expect(credit.locator("button, a, [tabindex]")).toHaveCount(0);
  await credit.getByText("Пополнение", { exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
  await expect(operations.locator("tbody tr")).toHaveCount(3);
  await expect(operations.getByRole("cell", { name: "+$37,00", exact: true })).toHaveCount(0);
  expect(apiCalls).toEqual([]);
});

test("a valid keyboard top-up plays one chime and returns focus to the form", async ({ page }) => {
  await page.addInitScript(() => {
    const start = OscillatorNode.prototype.start;
    let tones = 0;
    OscillatorNode.prototype.start = function (when) {
      start.call(this, when);
      document.documentElement.dataset.topUpTones = String(++tones);
    };
  });
  await page.goto("/app/billing");
  const amount = page.getByRole("spinbutton", { name: "Сумма, USD", exact: true });
  const root = page.locator("html");
  await expect(root).not.toHaveAttribute("data-top-up-tones", /\d+/);
  await amount.press("Enter");
  await expect(root).toHaveAttribute("data-top-up-tones", "2");
  await expect(page.locator(".topup-confirmation")).toHaveText("+$25,00");
  await expect(page.locator(".topup-confirmation")).toHaveCount(0);
  await expect(amount).toBeFocused();
  await expect(root).toHaveAttribute("data-top-up-tones", "2");
});

test("reduced motion and unavailable audio preserve the confirmation", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => {
    Object.defineProperty(window, "AudioContext", {
      value: class { constructor() { throw new DOMException("Audio unavailable", "NotSupportedError"); } },
    });
  });
  await page.goto("/app/billing");
  await page.getByRole("button", { name: "Пополнить на $25", exact: true }).click();
  const confirmation = page.locator(".topup-confirmation");
  await expect(confirmation).toHaveText("+$25,00");
  await expect(confirmation).toHaveCSS("animation-name", "none");
  await expect(confirmation).toHaveCSS("opacity", "1");
  await expect(confirmation).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Пополнить", exact: true })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Баланс: 67,80 USD", exact: true })).toBeVisible();
});

test("invalid amounts and missing payment selection cannot credit the wallet", async ({ page }) => {
  await page.goto("/app/billing");
  const amount = page.getByRole("spinbutton", { name: "Сумма, USD", exact: true });
  const submit = page.getByRole("button", { name: "Пополнить", exact: true });
  for (const value of ["0", "-1", "1.5", "1001"]) {
    await amount.fill(value);
    await expect(submit).toBeDisabled();
    await amount.press("Enter");
    await expect(page.getByRole("alert")).toHaveText("Введите целую сумму от 1 до 1 000 USD.");
    await expect(amount).toHaveAttribute("aria-invalid", "true");
    await expect(amount).toBeFocused();
    await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
  }
  await amount.fill("");
  await expect(submit).toBeDisabled();
  await page.getByRole("button", { name: "$10", exact: true }).click();
  await expect(page.getByRole("alert")).toHaveCount(0);
  const method = page.getByRole("combobox", { name: "Способ оплаты", exact: true });
  await method.click();
  await page.getByRole("option", { name: "Выберите способ", exact: true }).click();
  await expect(method).toHaveText("Выберите способ");
  await expect(submit).toBeDisabled();
  await amount.press("Enter");
  await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
  await method.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("End");
  await expect(page.getByRole("option", { name: "Банковский перевод", exact: true })).toHaveAttribute("data-active", "true");
  await page.keyboard.press("Enter");
  await expect(method).toContainText("Банковский перевод");
  await amount.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Баланс: 52,80 USD", exact: true })).toBeVisible();
});
