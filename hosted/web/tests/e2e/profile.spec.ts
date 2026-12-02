import { expect, test } from "@playwright/test";

test("preview profile shows balance, referrals and 2FA settings", async ({ page }) => {
  const requests: string[] = [];
  page.on("request", request => {
    if (new URL(request.url()).pathname.startsWith("/api/hosted/")) requests.push(request.url());
  });
  await page.goto("/app/profile");
  const main = page.getByRole("main");
  const balance = main.locator("section#balance");
  const referrals = main.getByRole("region", { name: "Рефералы", exact: true });
  const amount = page.getByRole("spinbutton", { name: "Сумма, USD", exact: true });
  const heading = main.getByRole("heading", { level: 1, name: "Баланс и профиль", exact: true });
  await expect(heading).toBeInViewport({ ratio: 1 });
  await expect(balance.locator(".balance-panel strong")).toHaveText("$42,80");
  await expect(main.getByRole("heading", { level: 2 })).toHaveText(["Баланс", "Рефералы", "Аккаунт и безопасность"]);
  await expect(main.locator(".customer-profile-section > h2.sr-only")).toHaveCount(2);
  await expect(main.getByRole("navigation", { name: "Профиль", exact: true })).toHaveCount(0);
  await expect(main.getByRole("region", { name: "История платежей", exact: true })).toBeVisible();
  await expect(main.getByRole("textbox", { name: "Ссылка для приглашения", exact: true })).toHaveValue(/^https:\/\/relay\.example\/login\?ref=/);
  await expect(main.getByRole("button", { name: "Скопировать ссылку", exact: true })).toBeVisible();
  await expect(main.getByRole("heading", { name: "Двухфакторная аутентификация", exact: true })).toBeVisible();
  await amount.fill("53");
  const scrollPane = page.locator(".relay-content");
  if (await scrollPane.evaluate(el => el.scrollHeight > el.clientHeight + 10)) {
    await heading.hover();
    const delta = await referrals.evaluate(element =>
      element.getBoundingClientRect().top - document.querySelector(".hosted-tools")!.getBoundingClientRect().bottom - 8);
    await page.mouse.wheel(0, Math.max(0, delta));
    await expect(referrals).toBeInViewport({ ratio: 1 });
  }
  const shortcut = page.locator(".hosted-tools .hosted-balance");
  await shortcut.press("Enter");
  await expect(page).toHaveURL(/\/app\/profile#balance$/);
  await expect(balance).toBeInViewport();
  await expect(balance).toBeFocused();
  await expect(amount).toHaveValue("53");
  await expect(referrals).toBeVisible();
  await page.goBack();
  await expect(page).toHaveURL(/\/app\/profile$/);
  await expect(main.getByRole("heading", { level: 1 })).toBeInViewport({ ratio: 1 });
  await page.goForward();
  await expect(page).toHaveURL(/\/app\/profile#balance$/);
  await expect(balance).toBeFocused();
  expect(await scrollPane.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  expect(requests).toEqual([]);
});

test("profile bookmarks jump to their section without hiding the rest", async ({ page }) => {
  const main = page.getByRole("main");
  for (const [url, id, jump] of [
    ["/app/billing", "balance", false], ["/preview.html?page=billing", "balance", false], ["/app/profile#account", "security", true],
    ["/app/profile?tab=referrals", "referrals", true], ["/preview.html?page=profile#referrals", "referrals", true],
  ] as const) {
    await page.goto(url);
    await expect(main.getByRole("heading", { level: 2 })).toHaveText(["Баланс", "Рефералы", "Аккаунт и безопасность"]);
    const target = main.locator(`section#${id}`);
    await expect(target).toBeInViewport();
    if (jump) await expect(target).toBeFocused();
    expect(await target.evaluate(element => {
      const tools = document.querySelector(".hosted-tools")!;
      return getComputedStyle(tools).position !== "sticky"
        || element.getBoundingClientRect().top >= tools.getBoundingClientRect().bottom;
    })).toBe(true);
  }
});

test("profile payment history filters static rows without opening a dialog", async ({ page }) => {
  await page.goto("/app/profile#balance");
  const history = page.getByRole("region", { name: "История платежей", exact: true });
  const rows = history.locator("tbody tr");
  await expect(rows).toHaveCount(3);
  await expect(rows.locator("button, a, [tabindex]")).toHaveCount(0);
  await history.getByRole("combobox", { name: "Тип платежа", exact: true }).click();
  await page.getByRole("option", { name: "Возврат платежа", exact: true }).click();
  await expect(rows).toHaveCount(1);
  await expect(rows.getByText("Возвращено", { exact: true })).toBeVisible();
  await rows.getByText("Возврат платежа", { exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("account settings align the actions and keep their height when dialogs open", async ({ page }, testInfo) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/app/profile");
  const referrals = page.locator(".profile-referral-panel");
  const security = page.locator("#security");
  const securityPanel = security.locator(".profile-security-panel");
  const setup = security.getByRole("button", { name: "Настроить 2FA", exact: true });
  await expect(setup).toBeVisible();
  await expect(setup).toHaveText("Настроить");
  await expect(setup).toHaveAccessibleDescription("Код из приложения при входе");
  await page.evaluate(() => document.fonts.ready);
  const action = (await setup.boundingBox())!;
  const title = (await security.getByRole("heading", { name: "Двухфакторная аутентификация", exact: true }).boundingBox())!;
  expect(title.x + title.width).toBeLessThan(action.x);
  expect(title.y + title.height / 2).toBeCloseTo(action.y + action.height / 2, 0);
  for (const label of ["Изменить имя", "Сменить пароль", "Привязать почту", "Настроить 2FA"]) {
    const box = (await security.getByRole("button", { name: label, exact: true }).boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(44);
    expect(box.x + box.width).toBeCloseTo(action.x + action.width, 0);
  }
  const [left, right] = await Promise.all([referrals.boundingBox(), securityPanel.boundingBox()]);
  expect(left).not.toBeNull();
  expect(right).not.toBeNull();
  const desktop = page.viewportSize()!.width >= 1024;
  if (desktop) {
    expect(right!.y).toBe(left!.y);
    expect(right!.x).toBeGreaterThan(left!.x + left!.width);
  } else {
    expect(right!.x).toBe(left!.x);
    expect(right!.y).toBeGreaterThan(left!.y + left!.height);
  }
  await expect(setup).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  await setup.hover();
  await expect(setup).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  await setup.click();
  const dialog = page.getByRole("dialog", { name: "Добавьте аккаунт в приложение", exact: true });
  await expect(dialog).toBeVisible();
  expect((await referrals.boundingBox())?.height).toBe(left!.height);
  expect((await securityPanel.boundingBox())?.height).toBe(right!.height);
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await referrals.getByRole("button", { name: "Вывести", exact: true }).click();
  const withdrawal = page.getByRole("dialog", { name: "Вывести", exact: true });
  await expect(withdrawal.getByRole("button", { name: "Запросить выплату", exact: true })).toBeVisible();
  expect((await referrals.boundingBox())?.height).toBe(left!.height);
  expect((await securityPanel.boundingBox())?.height).toBe(right!.height);
  await withdrawal.screenshot({ path: testInfo.outputPath("profile-payout.png"), animations: "disabled" });
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("2FA wizard adds, confirms and unlinks without calling the live API in the demo", async ({ page }, testInfo) => {
  const requests: string[] = [];
  page.on("request", request => {
    if (new URL(request.url()).pathname.startsWith("/api/hosted/")) requests.push(request.url());
  });
  await page.goto("/app/profile#security");
  const security = page.getByRole("region", { name: "Аккаунт и безопасность", exact: true });
  const setup = security.getByRole("button", { name: "Настроить 2FA", exact: true });
  const disable = security.getByRole("button", { name: "Отвязать 2FA", exact: true });
  const status = security.locator(".profile-security-factor .sr-only[role=status]");
  const off = security.locator('svg[data-icon="protection"]');
  const on = security.locator('svg[data-icon="security"]');
  await expect(security).toBeFocused();
  await expect(setup).toBeInViewport();
  await expect(status).toHaveText("Выключена");
  await expect(off).toBeVisible();
  await expect(on).toHaveCount(0);
  for (const label of ["Изменить имя", "Сменить пароль", "Привязать почту"]) {
    await page.keyboard.press("Tab");
    await expect(security.getByRole("button", { name: label, exact: true })).toBeFocused();
  }
  await page.keyboard.press("Tab");
  await expect(setup).toBeFocused();
  await expect(setup).toHaveCSS("text-decoration-line", "underline");
  await expect(setup).toHaveCSS("outline-style", "none");
  await page.keyboard.press("Enter");
  const panel = page.getByRole("dialog", { name: "Добавьте аккаунт в приложение", exact: true });
  const verify = page.getByRole("dialog", { name: "Подтвердите подключение 2FA", exact: true });
  const qrButton = panel.getByRole("button", { name: "QR-код", exact: true });
  const manualButton = panel.getByRole("button", { name: "Ключ", exact: true });
  const qr = panel.getByRole("img", { name: "Демонстрационный QR-код", exact: true });
  const copyKey = panel.getByRole("button", { name: "Скопировать ключ настройки", exact: true });
  const next = panel.getByRole("button", { name: "Продолжить", exact: true });
  const code = verify.getByRole("textbox", { name: "Код из приложения", exact: true });
  const enable = verify.getByRole("button", { name: "Включить", exact: true });
  const hint = verify.getByText("Тестовый код: 000000", { exact: true });
  await expect(qrButton).toHaveAttribute("aria-pressed", "true");
  await qrButton.hover();
  await expect(qrButton).toHaveCSS("border-top-width", "0px");
  const selectedFill = await qrButton.evaluate(button => getComputedStyle(button).backgroundColor);
  await expect(manualButton).not.toHaveCSS("background-color", selectedFill);
  await expect(panel.getByRole("textbox")).toHaveCount(0);
  await expect(qr).toBeInViewport({ ratio: 1 });
  const qrBox = await qr.boundingBox();
  expect(qrBox!.height).toBeGreaterThanOrEqual(200);
  expect(qrBox!.height).toBeCloseTo(qrBox!.width, 0);
  await expect(copyKey).toBeHidden();
  await page.keyboard.press("Tab");
  await expect(manualButton).toBeFocused();
  await expect(manualButton).toHaveCSS("text-decoration-line", "underline");
  await page.keyboard.press("Space");
  await expect(manualButton).toHaveAttribute("aria-pressed", "true");
  await expect(manualButton).toHaveCSS("background-color", selectedFill);
  await expect(manualButton).toHaveCSS("border-top-width", "0px");
  await expect(manualButton).toHaveCSS("outline-style", "none");
  await page.emulateMedia({ forcedColors: "active" });
  await expect(manualButton).toHaveCSS("outline-style", "solid");
  await page.emulateMedia({ forcedColors: "none" });
  await expect(qr).toBeHidden();
  await expect(copyKey).toBeVisible();
  await manualButton.press("Escape");
  await expect(panel).toBeHidden();
  await expect(setup).toBeFocused();
  await setup.press("Enter");
  await expect(qr).toBeVisible();
  await manualButton.click();
  await next.click();
  await expect(code).toBeFocused();
  const back = verify.getByRole("button", { name: "Назад", exact: true });
  await back.hover();
  await expect(back).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
  await expect(back).toHaveCSS("background-color", selectedFill);
  await verify.locator(".profile-inline").screenshot({ path: testInfo.outputPath("two-factor-back-hover.png") });
  await page.keyboard.press("Tab");
  await expect(back).toBeFocused();
  await expect(back).toHaveCSS("text-decoration-line", "underline");
  await expect(back).toHaveCSS("outline-width", "0px");
  await page.emulateMedia({ forcedColors: "active" });
  await expect(back).toHaveCSS("outline-style", "solid");
  await page.emulateMedia({ forcedColors: "none" });
  await page.keyboard.press("Enter");
  await expect(manualButton).toHaveAttribute("aria-pressed", "true");
  await next.click();
  await expect(hint).toBeVisible();
  await expect(code).toHaveAccessibleDescription("Тестовый код: 000000");
  const [hintBox, labelBox, inputBox] = await Promise.all([
    hint.boundingBox(), verify.locator("label").boundingBox(), code.boundingBox(),
  ]);
  expect(hintBox!.x + hintBox!.width).toBeCloseTo(inputBox!.x + inputBox!.width, 0);
  expect(hintBox!.x).toBeGreaterThan(labelBox!.x + labelBox!.width);
  expect(hintBox!.y).toBeLessThan(labelBox!.y + labelBox!.height);
  await expect(enable).toBeDisabled();
  await code.fill("111111");
  await enable.click();
  await expect(verify.getByRole("alert")).toBeVisible();
  await code.fill("000000");
  await enable.click();
  await expect(verify).toBeHidden();
  await expect(disable).toBeFocused();
  await expect(status).toHaveText("Включена");
  await expect(on).toBeVisible();
  await expect(off).toHaveCount(0);

  await disable.click();
  const turnOff = page.getByRole("dialog", { name: "Отвязать 2FA", exact: true });
  const confirmUnlink = turnOff.getByRole("button", { name: "Отвязать", exact: true });
  await expect(confirmUnlink).toBeDisabled();
  await expect(status).toHaveText("Включена");
  await turnOff.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(turnOff).toBeHidden();
  await expect(disable).toBeFocused();
  await disable.click();
  await turnOff.getByRole("textbox", { name: "Код из приложения", exact: true }).fill("000000");
  await confirmUnlink.click();
  await expect(turnOff).toBeHidden();
  await expect(setup).toBeFocused();
  await expect(status).toHaveText("Выключена");
  await expect(off).toBeVisible();
  expect(requests).toEqual([]);
});

test("referral tier progress stays visible while help opens without shifting the card", async ({ page }, testInfo) => {
  await page.goto("/app/profile#referrals");
  const referrals = page.getByRole("region", { name: "Рефералы", exact: true });
  const stats = referrals.locator(".profile-referral-stats");
  const help = referrals.getByRole("button", { name: "Как работают приглашения", exact: true });
  const rules = referrals.getByRole("group", { name: "Как работают приглашения", exact: true });
  const progress = referrals.getByRole("progressbar", { name: /^До 10\s*% — ещё \$751,00 оборота$/ });
  const release = referrals.getByText(/^Ближайшее начисление:/);
  await expect(referrals.getByRole("heading", { name: "Приглашения", exact: true })).toBeVisible();
  await expect(referrals.getByText(/^Ставка 7\s*%$/)).toBeVisible();
  await expect(help).toHaveAccessibleDescription(/^Ставка с новых пополнений: 7\s*%$/);
  await expect(stats.locator("dt")).toHaveText(["Ожидается", "Приглашено"]);
  await expect(stats.locator("dd")).toHaveText(["+$4,00", "8"]);
  await expect(referrals.locator(".profile-referral-reward dd")).toHaveText("$62,45");
  await expect(referrals.getByText(/^Другу \+5\s+% на первое пополнение от \$10$/)).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  await expect(rules).toBeHidden();
  await expect(progress).toBeVisible();
  await expect(progress).toHaveCSS("height", "8px");
  await expect(progress).toHaveAttribute("value", "6245");
  await expect(referrals.getByText(/^62\s*%$/)).toBeVisible();
  await expect(release).toBeHidden();
  const buttons = referrals.getByRole("group", { name: "Действие с бонусами" });
  const link = referrals.getByRole("textbox", { name: "Ссылка для приглашения", exact: true });
  const [headingBox, helpBox, statsBox, buttonsBox, progressBox, linkBox] = await Promise.all([
    referrals.getByRole("heading", { name: "Приглашения", exact: true }).boundingBox(),
    help.boundingBox(), stats.boundingBox(), buttons.boundingBox(), progress.boundingBox(), link.boundingBox(),
  ]);
  expect(helpBox!.x).toBeGreaterThan(headingBox!.x + headingBox!.width);
  expect(helpBox!.y).toBeLessThan(headingBox!.y + headingBox!.height);
  expect(statsBox!.y).toBeLessThan(buttonsBox!.y);
  expect(progressBox!.y).toBeGreaterThan(buttonsBox!.y + buttonsBox!.height);
  expect(progressBox!.width).toBe(buttonsBox!.width);
  expect(linkBox!.y).toBeGreaterThan(progressBox!.y + progressBox!.height);
  await expect(referrals.getByRole("button", { name: "Ввести код", exact: true })).toHaveCount(0);
  await referrals.locator(".profile-referral-panel").screenshot({ path: testInfo.outputPath("referrals.png"), animations: "disabled" });
  const before = (await stats.boundingBox())!;
  await expect(referrals).toBeFocused();
  for (const control of [
    help,
    referrals.getByRole("button", { name: "На баланс API", exact: true }),
    referrals.getByRole("button", { name: "Вывести", exact: true }),
    link,
    referrals.getByRole("button", { name: "Скопировать ссылку", exact: true }),
  ]) {
    await page.keyboard.press("Tab");
    await expect(control).toBeFocused();
  }
  await expect(rules).toBeHidden();
  await help.press("Enter");
  await expect(help).toHaveAttribute("aria-expanded", "true");
  await expect(rules).toBeInViewport({ ratio: 1 });
  const overflow = await rules.locator(".hosted-tooltip-content").evaluate(el => ({
    horizontal: el.scrollWidth - el.clientWidth,
    vertical: el.scrollHeight - el.clientHeight,
  }));
  expect(overflow).toEqual({ horizontal: 0, vertical: 0 });
  await expect(rules).toContainText(/\+5\s+% на первое пополнение от \$10/);
  await expect(rules).toContainText(/7\s+% от \$500 чистого оборота, 10\s+% от \$2 000/);
  await expect(progress).toBeVisible();
  await expect(release).toBeVisible();
  await expect(rules).toContainText("Через 7 дней");
  await expect(rules).toContainText("Возвраты уменьшают бонус.");
  await rules.screenshot({ path: testInfo.outputPath("referral-help.png"), animations: "disabled" });
  expect((await stats.boundingBox())?.height).toBe(before.height);
  await page.keyboard.press("Escape");
  await expect(rules).toBeHidden();
  await expect(help).toHaveAttribute("aria-expanded", "false");
  await expect(help).toBeFocused();
  expect(await stats.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test.describe("referral help on touch screens", () => {
  test.use({ hasTouch: true });

  test("opens the explanation on tap and dismisses it outside", async ({ page }) => {
    await page.goto("/app/profile#referrals");
    const help = page.getByRole("button", { name: "Как работают приглашения", exact: true });
    const rules = page.getByRole("group", { name: "Как работают приглашения", exact: true });
    await help.tap();
    await expect(rules).toBeInViewport({ ratio: 1 });
    await page.getByText(/^Ставка 7\s*%$/).tap();
    await expect(rules).toBeHidden();
    await expect(help).toHaveAttribute("aria-expanded", "false");
  });
});

test("referral link has an attached copy button and stays selectable if clipboard access fails", async ({ page }) => {
  await page.goto("/app/profile#referrals");
  await page.evaluate(() => {
    let copied = "";
    const clipboard = { writeText: async (text: string) => { copied = text; }, readText: async () => copied };
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: clipboard });
  });
  const referrals = page.getByRole("region", { name: "Рефералы", exact: true });
  const link = referrals.getByRole("textbox", { name: "Ссылка для приглашения", exact: true });
  const copy = referrals.getByRole("button", { name: "Скопировать ссылку", exact: true });
  const url = await link.inputValue();
  const [field, button] = await Promise.all([link.boundingBox(), copy.boundingBox()]);
  expect(button!.x).toBeCloseTo(field!.x + field!.width, 1);
  expect(button!.y).toBe(field!.y);
  expect(button!.height).toBe(field!.height);
  expect(button!.width).toBeGreaterThanOrEqual(44);
  await expect(link).toHaveCSS("border-right-width", "0px");
  await expect(copy).toHaveCSS("border-top-left-radius", "0px");
  const iconColor = await link.evaluate(field => getComputedStyle(field).color);
  await expect(copy).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await copy.hover();
  await expect(copy).toHaveCSS("color", iconColor);
  if (await page.evaluate(() => matchMedia("(hover: hover)").matches)) {
    await expect(copy).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  }
  await expect(copy).toHaveCSS("border-top-width", "0px");
  await expect(copy).toHaveCSS("outline-style", "none");
  await link.hover();
  await link.focus();
  await page.keyboard.press("Tab");
  await expect(copy).toBeFocused();
  await page.keyboard.press("Enter");
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(url);
  await expect(copy).toBeFocused();
  await expect(copy).toHaveCSS("color", iconColor);
  await expect(copy).toHaveCSS("outline-style", "solid");
  await expect(copy).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await page.evaluate(() => {
    navigator.clipboard.writeText = async () => { throw new Error("Test clipboard refusal"); };
  });
  await copy.click();
  const hint = referrals.locator(".profile-link").getByRole("status");
  await expect(hint).toHaveText("Скопируйте выделенный текст вручную.");
  const [hintBox, copyBox] = await Promise.all([hint.boundingBox(), copy.boundingBox()]);
  expect(hintBox!.y).toBeGreaterThan(copyBox!.y + copyBox!.height);
  await expect(referrals.getByRole("textbox")).toHaveCount(1);
  await expect(link).toBeFocused();
  await expect(link).toHaveValue(url);
  expect(await link.evaluate((field: HTMLInputElement) =>
    field.selectionStart === 0 && field.selectionEnd === field.value.length)).toBe(true);
  expect(await referrals.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("referral dialogs keep focus inside without selecting the amount", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/app/profile#referrals");
  const referrals = page.getByRole("region", { name: "Рефералы", exact: true });
  const toApi = referrals.locator('[data-referral-action="api"]');
  const payout = referrals.locator('[data-referral-action="payout"]');

  await toApi.click();
  const transfer = page.getByRole("dialog", { name: "Перевести на API", exact: true });
  await expect(transfer).toBeVisible();
  const cancelTransfer = transfer.getByRole("button", { name: "Отмена", exact: true });
  await expect(cancelTransfer).toBeFocused();
  await expect(transfer.getByRole("combobox")).toHaveCount(0);
  await payout.evaluate(button => (button as HTMLElement).focus());
  await expect(cancelTransfer).toBeFocused();
  await cancelTransfer.click();
  await expect(transfer).toHaveCount(0);
  await expect(toApi).toBeFocused();

  await payout.press("Enter");
  const withdrawal = page.getByRole("dialog", { name: "Вывести", exact: true });
  const cancel = withdrawal.getByRole("button", { name: "Отмена", exact: true });
  const amount = withdrawal.getByRole("textbox", { name: "Сумма, USD", exact: true });
  const method = withdrawal.getByRole("combobox", { name: "Способ выплаты" });
  const confirm = withdrawal.getByRole("button", { name: "Запросить выплату", exact: true });
  await expect(cancel).toBeFocused();
  await method.click();
  const menu = withdrawal.getByRole("listbox");
  await expect(menu.getByRole("option", { name: "USDT" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(withdrawal).toBeVisible();
  await amount.fill("50");
  await expect(confirm).toBeEnabled();
  await cancel.focus();
  await page.keyboard.press("Tab");
  await expect(confirm).toBeFocused();
  await expect(confirm).toHaveCSS("text-decoration-line", "underline");
  await page.keyboard.press("Escape");
  await expect(withdrawal).toHaveCount(0);
  await expect(payout).toBeFocused();
});

test("preview transfers API credit and reserves a payout after showing terms", async ({ page }) => {
  const api: string[] = [];
  page.on("request", r => { if (new URL(r.url()).pathname.startsWith("/api/hosted/")) api.push(r.url()); });
  await page.goto("/app/profile#referrals");
  const referrals = page.getByRole("region", { name: "Рефералы", exact: true });
  const toApi = referrals.getByRole("button", { name: "На баланс API", exact: true });
  await toApi.click();
  const transfer = page.getByRole("dialog", { name: "Перевести на API", exact: true });
  await transfer.getByRole("textbox", { name: "Сумма, USD", exact: true }).fill("2,45");
  await transfer.getByRole("button", { name: "Перевести на API", exact: true }).click();
  await expect(page.locator("#balance .balance-panel strong")).toHaveText("$45,25");
  await expect(referrals.locator(".profile-referral-reward dd")).toHaveText("$60,00");

  const startPayout = referrals.getByRole("button", { name: "Вывести", exact: true });
  await startPayout.click();
  const withdrawal = page.getByRole("dialog", { name: "Вывести", exact: true });
  const withdraw = withdrawal.getByRole("button", { name: "Запросить выплату", exact: true });
  const amount = withdrawal.getByRole("textbox", { name: "Сумма, USD", exact: true });
  await expect(amount).not.toBeFocused();
  await expect(amount).toHaveAttribute("placeholder", "От $50,00");
  await withdrawal.getByRole("button", { name: "Макс", exact: true }).click();
  await expect(amount).toHaveValue("60");
  await expect(withdraw).toBeEnabled();
  await amount.press("Escape");
  await expect(referrals.locator('[data-referral-action="payout"]')).toBeFocused();
  await startPayout.click();
  await amount.fill("49,99");
  await expect(withdraw).toBeDisabled();
  await amount.fill("50");
  await expect(withdrawal.getByText(/^К получению \$49,00 · комиссия \$1,00 · /)).toBeVisible();
  const [cancel, confirm] = await Promise.all([
    withdrawal.getByRole("button", { name: "Отмена", exact: true }).boundingBox(), withdraw.boundingBox(),
  ]);
  expect(cancel!.y).toBeCloseTo(confirm!.y, 0);
  await withdraw.click();
  await expect(referrals.locator(".profile-referral-reward dd")).toHaveText("$10,00");
  await expect(startPayout).toBeVisible();
  await expect(startPayout).toBeDisabled();
  await expect(startPayout).toHaveAccessibleDescription("Дождитесь текущей выплаты");
  await expect(toApi).toBeFocused();
  await expect(referrals.locator(".profile-referral-history summary")).toContainText("В обработке: $50,00");
  await referrals.getByText("Выплаты", { exact: true }).click();
  const payout = referrals.locator(".profile-referral-history li");
  await expect(payout).toContainText("Заявка принята");
  await expect(payout.locator("strong")).toHaveText("$50,00");
  await expect(payout.locator("time")).toHaveAttribute("datetime", /^\d{4}-\d{2}-\d{2}T/);
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  expect(api).toEqual([]);
});

test("transfer keeps equal action buttons in place and explains an insufficient payout balance", async ({ page }, testInfo) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/app/profile#referrals");
  const referrals = page.getByRole("region", { name: "Рефералы", exact: true });
  const actions = referrals.locator(".profile-referral-buttons");
  const toApi = referrals.locator('[data-referral-action="api"]');
  const payout = referrals.locator('[data-referral-action="payout"]');
  const panel = referrals.locator(".profile-referral-panel");
  await expect(payout).toBeEnabled();
  const width = (await actions.boundingBox())!.width;
  const [apiBox, payoutBox] = await Promise.all([toApi.boundingBox(), payout.boundingBox()]);
  expect(payoutBox!.width).toBeCloseTo(apiBox!.width, 0);
  expect(payoutBox!.y).toBe(apiBox!.y);
  const cardHeight = (await panel.boundingBox())!.height;

  await toApi.click();
  const transfer = page.getByRole("dialog", { name: "Перевести на API", exact: true });
  const amount = transfer.getByRole("textbox", { name: "Сумма, USD", exact: true });
  const submit = transfer.getByRole("button", { name: "Перевести на API", exact: true });
  await expect(submit).toBeDisabled();
  await expect(transfer.getByText("Средства с баланса API нельзя вывести обратно.")).toBeVisible();
  const inactiveFill = await submit.evaluate(button => getComputedStyle(button).backgroundColor);
  await amount.fill("12,46");
  await expect(submit).toBeEnabled();
  await expect(submit).not.toHaveCSS("background-color", inactiveFill);
  expect((await actions.boundingBox())?.width).toBe(width);
  expect((await panel.boundingBox())?.height).toBe(cardHeight);
  expect(await transfer.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await transfer.screenshot({ path: testInfo.outputPath("referral-transfer.png"), animations: "disabled" });

  await submit.click();
  await expect(referrals.locator(".profile-referral-reward dd")).toHaveText("$49,99");
  await expect(amount).toBeHidden();
  await expect(payout).toBeVisible();
  await expect(payout).toBeDisabled();
  await expect(payout).toHaveAccessibleDescription("Вывод от $50,00");
  await expect(referrals.getByText("Вывод от $50,00", { exact: true })).toBeVisible();
  await expect(referrals.getByRole("status")).toHaveText("Бонус переведён на баланс API.");
  await expect(referrals.getByRole("status").locator("svg")).toHaveAttribute("aria-hidden", "true");
  expect((await actions.boundingBox())?.width).toBe(width);
  expect((await payout.boundingBox())?.width).toBe(payoutBox!.width);
  await panel.screenshot({ path: testInfo.outputPath("referral-transferred.png"), animations: "disabled" });
});
