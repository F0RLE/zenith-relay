import { expect, test } from "@playwright/test";

test("account actions stay together in the header and wrap clear of the workspace tools", async ({ page }) => {
  await page.goto("/admin/connections");
  const header = page.locator("header.owner-section-header:visible");
  const actions = header.locator(".owner-section-title-actions");
  await expect(actions.getByRole("button")).toHaveText(["Импорт", "Войти"]);
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  const [title, importButton, signIn, nav, tools] = await Promise.all([
    header.getByRole("heading", { name: "Подключения", exact: true }).boundingBox(),
    actions.getByRole("button", { name: "Импорт", exact: true }).boundingBox(),
    actions.getByRole("button", { name: "Войти", exact: true }).boundingBox(),
    header.getByRole("group", { name: "Разделы подключений" }).boundingBox(),
    page.locator(".hosted-tools").boundingBox(),
  ]);
  const width = page.viewportSize()!.width;
  expect(importButton!.y).toBeCloseTo(signIn!.y);
  expect(signIn!.x).toBeGreaterThanOrEqual(importButton!.x + importButton!.width);
  expect(signIn!.height).toBeGreaterThanOrEqual(44);
  expect(importButton!.height).toBeGreaterThanOrEqual(44);
  expect(nav!.y).toBeGreaterThanOrEqual(signIn!.y + signIn!.height);
  if (width === 320) expect(importButton!.y).toBeGreaterThanOrEqual(title!.y + title!.height);
  if (width >= 768) {
    expect(importButton!.x).toBeGreaterThan(title!.x + title!.width);
    expect(importButton!.y + importButton!.height / 2).toBeCloseTo(title!.y + title!.height / 2);
    expect(signIn!.x + signIn!.width).toBeLessThanOrEqual(tools!.x);
  }
  expect(await header.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("the demo account can switch between all three sign-in methods without leaving the pool", async ({ page }) => {
  await page.goto("/admin/connections");
  const card = page.getByRole("article", { name: "Code account", exact: true });
  const method = card.getByRole("combobox", { name: "Авторизация" });
  const single = page.getByRole("article", { name: "Text account", exact: true });
  const singleMethod = single.getByText("SIWC", { exact: true });
  const plan = card.getByText("Plus", { exact: true });
  const list = page.getByRole("listbox", { name: "Авторизация", exact: true });
  await expect(method).toHaveText("Excel / BPS");
  await expect(method).toHaveCSS("border-top-width", "0px");
  await expect(method).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(singleMethod).toBeVisible();
  await expect(single.getByRole("combobox")).toHaveCount(0);
  const [switchStyle, labelStyle] = await Promise.all([method, singleMethod].map(locator => locator.evaluate(element => {
    const style = getComputedStyle(element);
    return [style.height, style.padding, style.borderRadius, style.backgroundColor, style.color, style.fontSize, style.fontWeight, style.lineHeight];
  })));
  expect(labelStyle).toEqual(switchStyle);
  const [planBox, methodBox, actionsBox, titleBox, headingBox, singleMethodHeading] = await Promise.all([
    plan.boundingBox(), method.boundingBox(), card.locator(".owner-resource-header-actions").boundingBox(),
    card.getByRole("heading").boundingBox(), card.locator("header").boundingBox(),
    single.locator("header").boundingBox(),
  ]);
  expect(methodBox!.height).toBeLessThan(30);
  expect(methodBox!.y - (titleBox!.y + titleBox!.height)).toBeGreaterThanOrEqual(0);
  expect(methodBox!.y - (titleBox!.y + titleBox!.height)).toBeLessThanOrEqual(4);
  expect(headingBox!.height).toBeCloseTo(singleMethodHeading!.height);
  expect(planBox!.y + planBox!.height / 2).toBeCloseTo(methodBox!.y + methodBox!.height / 2);
  expect(methodBox!.x).toBeGreaterThanOrEqual(planBox!.x + planBox!.width);
  expect(methodBox!.x + methodBox!.width).toBeLessThanOrEqual(actionsBox!.x);

  await method.press("Enter");
  await expect(list).toBeVisible();
  await expect(method).toHaveCSS("text-decoration-line", "underline");
  await page.keyboard.press("Escape");
  await expect(list).toBeHidden();
  await expect(method).toBeFocused();
  await method.click();
  await plan.click();
  await expect(list).toBeHidden();
  await expect(method).toHaveText("Excel / BPS");

  for (const next of ["SIWC", "Codex", "Excel / BPS"]) {
    await method.click();
    await expect(list.getByRole("option")).toHaveText(["Excel / BPS", "SIWC", "Codex"]);
    await list.getByRole("option", { name: next, exact: true }).click();
    await expect(method).toHaveText(next);
    await expect(card.getByRole("button", { name: "Убрать из пула", exact: true })).toHaveAttribute("aria-pressed", "true");
  }
});

test.describe("touch sign-in switch", () => {
  test.use({ hasTouch: true });
  test("the compact switch is tappable outside the label without covering other controls", async ({ page }) => {
    await page.goto("/admin/connections");
    const card = page.getByRole("article", { name: "Code account", exact: true });
    const method = card.getByRole("combobox", { name: "Авторизация" });
    const title = card.getByRole("heading");
    const slider = card.getByRole("slider", { name: /Лимит расхода: 5 часов/ });
    await method.scrollIntoViewIfNeeded();
    const [triggerBox, titleBox, sliderBox, actionsBox] = await Promise.all([
      method.boundingBox(), title.boundingBox(), slider.boundingBox(), card.locator(".owner-resource-header-actions").boundingBox(),
    ]);
    const x = triggerBox!.x + triggerBox!.width / 2;
    const start = titleBox!.y + titleBox!.height;
    const y = start + 43.5;
    expect(triggerBox!.width).toBeGreaterThanOrEqual(44);
    expect(y).toBeGreaterThan(triggerBox!.y + triggerBox!.height);
    expect(y).toBeLessThan(sliderBox!.y);
    expect(triggerBox!.x + triggerBox!.width).toBeLessThanOrEqual(actionsBox!.x);
    const hit = await method.evaluate((trigger, { x, start }) => ({
      clearTitle: !trigger.contains(document.elementFromPoint(x, start - 1)),
      touchZone: Array.from({ length: 44 }, (_, i) => trigger.contains(document.elementFromPoint(x, start + i + 0.5))).every(Boolean),
    }), { x, start });
    expect(hit).toEqual({ clearTitle: true, touchZone: true });
    await page.touchscreen.tap(x, y);
    await expect(page.getByRole("listbox", { name: "Авторизация", exact: true })).toBeVisible();
  });
});

test("preview account import reviews paste and files before adding only checked accounts", async ({ page }, testInfo) => {
  const apiCalls: string[] = [];
  page.on("request", request => {
    const url = new URL(request.url());
    if (url.pathname.startsWith("/api/") || url.hostname !== "127.0.0.1") apiCalls.push(url.pathname);
  });
  await page.goto("/admin/connections");
  const start = page.getByRole("button", { name: "Импорт", exact: true });
  const dialog = page.getByRole("dialog", { name: "Импорт учётных записей" });
  const choose = dialog.getByRole("button", { name: "Выбрать JSON-файл", exact: true });
  const paste = dialog.getByRole("textbox", { name: "Вставьте JSON" });
  const review = dialog.getByRole("button", { name: "Просмотреть", exact: true });
  const cards = page.locator(".owner-resource-grid:visible article");
  await start.press("Enter");
  await expect(choose).toBeFocused();
  await expect(review).toBeDisabled();
  await page.screenshot({ path: testInfo.outputPath("account-import-source.png"), animations: "disabled" });

  await dialog.getByRole("button", { name: "Вставить пример" }).click();
  await expect(paste).toBeFocused();
  await review.click();
  await expect(dialog.getByRole("heading", { name: "Выберите учётные записи" })).toBeFocused();
  await expect(dialog.getByRole("button", { name: "Импортировать: 2", exact: true })).toBeEnabled();
  await dialog.getByRole("button", { name: "Назад", exact: true }).click();
  await expect(paste).toHaveValue(/relay-preview-accounts/);
  await expect(paste).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(start).toBeFocused();
  await expect(cards).toHaveCount(2);

  await start.click();
  await paste.fill('{"access_token":"synthetic-not-a-token"}');
  await review.click();
  await expect(dialog.getByRole("alert")).toHaveText("Выберите экспорт Zenith из Desktop или используйте пример JSON.");
  await expect(paste).toHaveAttribute("aria-invalid", "true");
  const chooser = page.waitForEvent("filechooser");
  await choose.click();
  await (await chooser).setFiles({
    name: "fixture-accounts.json",
    mimeType: "application/json",
    buffer: Buffer.from(JSON.stringify({
      format: "relay-preview-accounts",
      accounts: [
        { name: "Code account", method: "excel_bps" },
        { name: "File fixture", method: "excel_bps" },
        { name: "Skipped fixture", method: "siwc" },
      ],
    })),
  });
  await expect(dialog.getByRole("checkbox", { name: "Выбрать: Code account", exact: true })).toBeDisabled();
  await expect(dialog.getByText("Дубликат", { exact: true })).toBeVisible();
  await expect(page.locator(".owner-resource-grid:visible article")).toHaveCount(2);
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("account-import-review.png"), animations: "disabled" });
  const all = dialog.getByRole("checkbox", { name: "Выбрать все", exact: true });
  await all.uncheck();
  await expect(dialog.getByRole("button", { name: "Импортировать: 0", exact: true })).toBeDisabled();
  await dialog.getByRole("checkbox", { name: "Выбрать: File fixture", exact: true }).check();
  await dialog.getByRole("button", { name: "Импортировать: 1", exact: true }).click();
  await expect(start).toBeFocused();
  await expect(cards).toHaveCount(3);
  const added = cards.filter({ has: page.getByRole("heading", { name: "File fixture", exact: true }) });
  await expect(added).toHaveAttribute("data-in-pool", "false");
  await expect(added).toContainText("Excel / BPS");
  await expect(cards.filter({ hasText: "Skipped fixture" })).toHaveCount(0);
  expect(apiCalls).toEqual([]);
  await page.reload();
  await expect(cards).toHaveCount(2);
});

test("Desktop Zenith exports drop into the account page and the open import dialog", async ({ page }, testInfo) => {
  const apiCalls: string[] = [];
  page.on("request", request => {
    const url = new URL(request.url());
    if (url.hostname !== "127.0.0.1" || url.pathname.startsWith("/api/")) apiCalls.push(url.pathname);
  });
  await page.goto("/admin/connections");
  const cards = page.locator(".owner-resource-grid:visible article");
  const content = page.locator(".owner-connection-controls:visible");
  const overlay = page.locator(".owner-account-drop");
  const dialog = page.getByRole("dialog", { name: "Импорт учётных записей" });
  const choose = dialog.getByRole("button", { name: "Выбрать JSON-файл" });
  const dataTransfer = await page.evaluateHandle(() => {
    const files = new DataTransfer();
    const row = (name: string, kind: string) => ({
      name, provider: "openai", oauth_client_kind: kind,
      auth: { type: "oauth", accessToken: "synthetic-private-token" },
      ...(kind === "siwc" && { siwc: { issuer: "https://auth.openai.com", clientId: "oaiapp_fixture",
        hostId: "fixture-host", subject: "fixture-subject", scopes: ["openid"] } }),
      password: "synthetic-private-password",
    });
    files.items.add(new File([JSON.stringify({
      format: "zenith", version: 1,
      accounts: [{
        name: "legacy-private@example.test", provider: "openai",
        auth: { type: "oauth", accessToken: "synthetic-private-token" },
      }],
    })], "zenith.json", { type: "application/json" }));
    files.items.add(new File([JSON.stringify({
      format: "zenith", version: 2, proxies: ["http://synthetic-user:synthetic-private-proxy@proxy.example.test:8123/"],
      accounts: [{ ...row("Export SIWC", "siwc"), proxyIndex: 0 }, row("Export Excel", "excel_bps")],
      routes: [{ members: [0, 1], selected: 1 }],
    })], "zenith-with-proxy.json", { type: "application/json" }));
    return files;
  });
  const drag = { dataTransfer };
  await content.dispatchEvent("dragenter", drag);
  await expect(overlay).toHaveText("Отпустите файлы для импорта");
  await page.screenshot({ path: testInfo.outputPath("account-drop.png"), animations: "disabled" });
  await content.dispatchEvent("dragleave", drag);
  await expect(overlay).toHaveCount(0);
  await expect(dialog).toHaveCount(0);
  await content.dispatchEvent("dragover", drag);
  await content.dispatchEvent("drop", drag);
  await expect(overlay).toHaveCount(0);
  await expect(dialog.getByRole("heading", { name: "Выберите учётные записи" })).toBeFocused();
  await expect(dialog.getByText("Только предпросмотр. Сессии и заметки не переносятся.")).toBeVisible();
  await expect(dialog.locator(".owner-account-import-list > li")).toHaveCount(2);
  await expect(dialog.locator(".owner-account-import-methods [data-current]")).toHaveText(/Excel \/ BPS.*Выбран в Desktop/);
  await expect(dialog).not.toContainText(/synthetic-private|legacy-private@example\.test/);
  await expect(cards).toHaveCount(2);

  await dialog.getByRole("button", { name: "Назад", exact: true }).click();
  await expect(choose).toBeFocused();
  await choose.dispatchEvent("dragover", drag);
  await expect(choose).toHaveAttribute("data-drag-over", "true");
  await page.screenshot({ path: testInfo.outputPath("account-dialog-drop.png"), animations: "disabled" });
  await choose.dispatchEvent("drop", drag);
  await expect(dialog.getByRole("checkbox", { name: "Выбрать: Export Excel", exact: true })).toBeChecked();
  await expect(dialog.getByRole("button", { name: "Импортировать: 2", exact: true })).toBeEnabled();
  await page.screenshot({ path: testInfo.outputPath("account-desktop-review.png"), animations: "disabled" });
  await dialog.getByRole("checkbox", { name: "Выбрать: l***@e***.test", exact: true }).uncheck();
  await dialog.getByRole("button", { name: "Импортировать: 1", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(cards).toHaveCount(3);
  const card = page.getByRole("article", { name: "Export Excel", exact: true });
  await expect(card).toHaveAttribute("data-in-pool", "false");
  const method = card.getByRole("combobox", { name: "Авторизация" });
  await expect(method).toContainText("Excel / BPS");
  await method.click();
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(method).toContainText("SIWC");
  await card.locator(".owner-membership-action").click();
  await expect(card.locator(".owner-membership-action")).toHaveAttribute("aria-pressed", "true");
  await card.screenshot({ path: testInfo.outputPath("account-desktop-linked-card.png"), animations: "disabled" });
  await expect(cards.filter({ hasText: "l***@e***.test" })).toHaveCount(0);
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))).not.toMatch(/Export Excel|synthetic-private/);
  expect(apiCalls).toEqual([]);
  await page.reload();
  await expect(cards).toHaveCount(2);
  await dataTransfer.dispose();
});

test("Desktop preview keeps different people with the same masked label and recognizes a renamed reimport", async ({ page }) => {
  await page.goto("/admin/connections");
  const open = page.getByRole("button", { name: "Импорт", exact: true });
  const dialog = page.getByRole("dialog", { name: "Импорт учётных записей" });
  const row = (name: string, userId?: string) => ({ name, provider: "openai", oauth_client_kind: "codex",
    identity: { accountId: "fixture-workspace", userId }, auth: { type: "oauth", accessToken: "fixture-token" } });
  const choose = async (accounts: ReturnType<typeof row>[]) => {
    await open.click();
    await dialog.locator('input[type="file"]').setInputFiles({
      name: "zenith.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify({ format: "zenith", version: 1, accounts })),
    });
  };
  await choose([row("anna@example.test", "first"), row("alex@example.test", "second")]);
  await expect(dialog.getByText("a***@e***.test", { exact: true })).toHaveCount(2);
  await dialog.getByRole("button", { name: "Импортировать: 2", exact: true }).click();
  await choose([row("Renamed", "first"), row("anna@example.test"), row("alex@example.test")]);
  await expect(dialog.getByRole("checkbox", { name: "Выбрать: Renamed" })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Импортировать: 2", exact: true })).toBeEnabled();
});

test("a 25-account batch keeps the confirmation visible while the list scrolls", async ({ page }, testInfo) => {
  await page.goto("/admin/connections");
  await page.getByRole("button", { name: "Импорт", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Импорт учётных записей" });
  const accounts = Array.from({ length: 25 }, (_, index) => ({
    name: `Batch account ${index + 1}`, provider: "openai", oauth_client_kind: "excel_bps",
    auth: { type: "oauth", accessToken: "synthetic-access" },
  }));
  await dialog.locator('input[type="file"]').setInputFiles({
    name: "zenith.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify({ format: "zenith", version: 1, accounts })),
  });
  const list = dialog.getByRole("list", { name: "Выберите учётные записи" });
  const confirm = dialog.getByRole("button", { name: "Импортировать: 25", exact: true });
  await expect(list.getByRole("listitem")).toHaveCount(25);
  await expect(confirm).toBeInViewport({ ratio: 1 });
  await expect(list.getByText("Batch account 25", { exact: true })).not.toBeInViewport();
  await page.screenshot({ path: testInfo.outputPath("account-import-batch.png"), animations: "disabled" });
  await dialog.getByRole("checkbox", { name: "Выбрать: Batch account 25", exact: true }).uncheck();
  await expect(dialog.getByRole("button", { name: "Импортировать: 24", exact: true })).toBeInViewport({ ratio: 1 });
});

test("a file drop cannot replace another account dialog", async ({ page }) => {
  await page.goto("/admin/connections");
  await page.getByRole("button", { name: "Войти", exact: true }).click();
  const signIn = page.getByRole("dialog", { name: "Войти", exact: true });
  await expect(signIn).toBeVisible();
  expect(await signIn.evaluate(dialog => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File(["{}"], "zenith.json"));
    const event = new DragEvent("drop", { dataTransfer, bubbles: true, cancelable: true });
    dialog.dispatchEvent(event);
    return event.defaultPrevented;
  })).toBe(true);
  await expect(signIn).toBeVisible();
  await expect(page.getByRole("dialog", { name: "Импорт учётных записей" })).toHaveCount(0);
});

test("Connections has Desktop's five sections with stable links", async ({ page }) => {
  await page.goto("/admin/connections");
  const header = page.locator("header.owner-section-header:visible");
  const nav = header.getByRole("group", { name: "Разделы подключений" });
  const tab = (name: string) => nav.getByRole("button", { name, exact: true });
  await expect(nav.getByRole("button")).toHaveText(["Учётные записи", "Источники API", "Прокси", "Автоматизация", "Корзина"]);
  await expect(tab("Учётные записи")).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".owner-resource-summary:visible dd")).toHaveText(["2", "2", "0", "0"]);
  const totalIcon = page.locator(".owner-resource-summary:visible dt").filter({ hasText: "Всего" }).locator("svg");
  await expect(totalIcon).toHaveAttribute("data-icon", "user");
  await tab("Источники API").click();
  await expect(totalIcon).toHaveAttribute("data-icon", "provider");
  await tab("Прокси").click();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=proxies$/);
  await tab("Автоматизация").click();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=automations$/);
  await page.goBack();
  await expect(tab("Прокси")).toHaveAttribute("aria-pressed", "true");
  await page.goForward();
  await expect(tab("Автоматизация")).toHaveAttribute("aria-pressed", "true");
  await page.reload();
  await expect(tab("Автоматизация")).toHaveAttribute("aria-pressed", "true");
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("Connections puts tabs and the automation action beside the title when they fit", async ({ page }) => {
  await page.goto("/admin/connections?tab=automations");
  const header = page.locator("header.owner-section-header:visible");
  const title = header.getByRole("heading", { name: "Подключения" });
  const nav = header.getByRole("group", { name: "Разделы подключений" });
  await expect(title).toBeVisible();
  await page.evaluate(() => document.fonts.ready.then(() => undefined));

  const action = header.getByRole("button", { name: "Добавить автоматизацию", exact: true });
  await expect(action).toBeVisible();
  const [titleBox, tabsBox, actionBox, toolsBox] = await Promise.all([
    title.boundingBox(), nav.boundingBox(), action.boundingBox(), page.locator(".hosted-tools").boundingBox(),
  ]);
  if (page.viewportSize()!.width === 1440) {
    expect(tabsBox!.x).toBeGreaterThan(titleBox!.x + titleBox!.width);
    expect(tabsBox!.y).toBeCloseTo(titleBox!.y);
    expect(actionBox!.y + actionBox!.height / 2).toBeCloseTo(tabsBox!.y + tabsBox!.height / 2);
    expect(actionBox!.x).toBeGreaterThan(tabsBox!.x + tabsBox!.width);
    expect(actionBox!.x + actionBox!.width).toBeLessThan(toolsBox!.x);
  } else {
    expect(tabsBox!.y).toBeGreaterThanOrEqual(titleBox!.y + titleBox!.height);
    expect(actionBox!.y).toBeGreaterThanOrEqual(tabsBox!.y);
  }
  expect(await header.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("account toolbar matches Desktop and selection follows the combined filters", async ({ page }, testInfo) => {
  await page.goto("/admin/connections");
  const controls = page.locator(".owner-connection-controls:visible");
  const toolbar = controls.locator(".owner-connection-toolbar");
  const search = toolbar.getByRole("searchbox", { name: "Поиск подключений" });
  const all = toolbar.getByRole("checkbox", { name: "Выбрать все показанные подключения" });
  const pool = toolbar.getByRole("combobox", { name: "Пул", exact: true });
  const subscription = toolbar.getByRole("combobox", { name: "Подписка", exact: true });
  const auth = toolbar.getByRole("combobox", { name: "Авторизация", exact: true });
  const tools = toolbar.locator(".owner-resource-tools").getByRole("button");
  const cards = page.locator(".owner-resource-grid:visible article");
  await expect(toolbar.getByRole("combobox")).toHaveText(["Пул: Все", "Подписка: Все", "Авторизация: Все"]);
  await expect(search).toHaveAttribute("placeholder", "Поиск");
  await expect(controls.locator(".owner-resource-economics")).toHaveCount(0);
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  expect(await toolbar.evaluate(row => {
    const outer = row.getBoundingClientRect();
    const fields = [...row.querySelectorAll('input[type="search"], .option-trigger')];
    const appearance = (field: Element) => {
      const { borderTop, borderRadius, backgroundColor, height } = getComputedStyle(field);
      return [borderTop, borderRadius, backgroundColor, height].join("|");
    };
    const boxes = fields.map(field => field.getBoundingClientRect());
    const fit = boxes.every(box => box.left >= outer.left && box.right <= outer.right);
    const sameLine = outer.width <= 800 || boxes.every(box => Math.abs(box.top - boxes[0]!.top) < 1);
    return fit && sameLine && new Set(fields.map(appearance)).size === 1;
  })).toBe(true);

  async function expectCompactToolbar() {
    if (page.viewportSize()!.width > 390) return;
    const [check, query, poolFilter, planFilter, authFilter, ...commands] = await Promise.all(
      [all, search, pool, subscription, auth, ...await tools.all()].map(control => control.boundingBox()),
    );
    expect(check!.y).toBeCloseTo(query!.y);
    expect(check!.x + check!.width).toBeLessThanOrEqual(query!.x);
    expect(poolFilter!.y).toBeGreaterThan(query!.y + query!.height);
    expect(poolFilter!.y).toBeCloseTo(planFilter!.y);
    expect(poolFilter!.x + poolFilter!.width).toBeLessThan(planFilter!.x);
    expect(authFilter!.y).toBeGreaterThan(poolFilter!.y + poolFilter!.height);
    expect(commands).toHaveLength(3);
    for (const command of commands) {
      expect(command!.y).toBeCloseTo(authFilter!.y);
      expect(command!.x).toBeGreaterThanOrEqual(authFilter!.x + authFilter!.width);
      expect(command!.width).toBeGreaterThanOrEqual(44);
      expect(command!.height).toBeGreaterThanOrEqual(44);
    }
    expect(await toolbar.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    expect(await toolbar.locator(".option-trigger > .option-value").evaluateAll(labels => labels.every(label =>
      label.scrollWidth <= label.clientWidth && label.scrollHeight <= label.clientHeight,
    ))).toBe(true);
  }
  await expectCompactToolbar();
  await page.screenshot({ path: testInfo.outputPath("connections-toolbar.png"), animations: "disabled" });

  await auth.click();
  await page.getByRole("option", { name: "Excel / BPS", exact: true }).click();
  await expect(auth).toHaveText("Авторизация: Excel / BPS");
  await expect(cards.first()).toHaveAccessibleName("Code account");
  await expectCompactToolbar();
  await auth.press("Enter");
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(auth).toHaveText("Авторизация: SIWC");
  await expect(cards).toHaveCount(1);
  await expect(cards.first()).toHaveAccessibleName("Text account");
  await search.fill("Code");
  await expect(cards).toHaveCount(0);
  await expect(all).toBeDisabled();
  await search.clear();
  await expect(cards).toHaveCount(1);

  await all.check();
  await expect(toolbar.getByRole("status")).toHaveText("Выбрано: 1");
  await expect(toolbar.getByRole("searchbox")).toHaveCount(0);
  expect(await toolbar.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await toolbar.getByRole("button", { name: "Снять выделение", exact: true }).click();
  await expect(search).toBeFocused();
  await expect(auth).toHaveText("Авторизация: SIWC");
  await expect(controls.locator(".owner-resource-summary dd")).toHaveText(["2", "2", "0", "0"]);

  await all.check();
  await toolbar.getByRole("button", { name: "Убрать из пула", exact: true }).click();
  await expect(controls.locator(".owner-resource-summary dd")).toHaveText(["2", "1", "0", "0"]);
  await pool.click();
  await page.getByRole("option", { name: "В пуле", exact: true }).click();
  await expect(cards).toHaveCount(0);
  await pool.click();
  await page.getByRole("option", { name: "Вне пула", exact: true }).click();
  await expect(cards.first()).toHaveAccessibleName("Text account");
});

test("preview sign-in opens beside notes and adds the account outside the pool", async ({ page }, testInfo) => {
  const external: string[] = [];
  page.on("request", request => {
    const url = new URL(request.url());
    if (url.hostname !== "127.0.0.1" || url.pathname.startsWith("/api/")) external.push(url.pathname);
  });
  await page.goto("/admin/connections");
  const header = page.locator("header.owner-section-header:visible");
  const signIn = header.getByRole("button", { name: "Войти", exact: true });
  await expect(page.locator(".owner-connection-toolbar").getByRole("button", { name: "Войти", exact: true })).toHaveCount(0);
  await signIn.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  const panel = dialog.getByRole("region", { name: "Страница входа", exact: true });
  const open = dialog.getByRole("button", { name: "Открыть форму", exact: true });
  const notes = dialog.getByRole("button", { name: "Заметки", exact: true });
  const name = panel.getByRole("textbox", { name: "Имя", exact: true });
  const email = dialog.getByLabel("Почта", { exact: true });
  const password = dialog.getByLabel("Пароль", { exact: true });
  const phone = dialog.getByLabel("Телефон", { exact: true });
  const secret = dialog.getByLabel("Секрет 2FA", { exact: true });
  const codex = dialog.getByRole("radio", { name: "Codex", exact: true });
  await expect(codex).toBeFocused();
  await expect(codex).toBeChecked();
  await expect(panel).toHaveText("Здесь откроется тестовая форма.");
  await expect(dialog.getByRole("timer")).toContainText(/\d{1,2}:\d{2}/);
  await page.keyboard.press("Escape");
  await expect(signIn).toBeFocused();
  await signIn.click();
  await notes.click();
  await expect(notes).toHaveAttribute("aria-expanded", "true");
  await expect(password).toHaveAttribute("type", "password");
  await expect(secret).toHaveAttribute("type", "password");
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  const [controlsBox, panelBox] = await Promise.all([dialog.locator(".owner-sign-in-controls").boundingBox(), panel.boundingBox()]);
  if (page.viewportSize()!.width > 700) {
    expect(panelBox!.x).toBeGreaterThan(controlsBox!.x + controlsBox!.width);
    expect(panelBox!.y).toBeCloseTo(controlsBox!.y);
  } else {
    expect(panelBox!.y).toBeGreaterThan(controlsBox!.y + controlsBox!.height);
  }
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("connections-sign-in.png"), animations: "disabled" });
  await email.fill("fixture@example.test");
  await password.fill("fixture-password");
  await phone.fill("+12025550100");
  await secret.fill("TESTFIXTURESECRET");
  await dialog.getByRole("button", { name: "Показать: Пароль", exact: true }).click();
  await expect(password).toHaveAttribute("type", "text");
  await notes.click();
  await expect(password).toHaveCount(0);
  await notes.click();
  await expect(password).toHaveAttribute("type", "password");
  await expect(password).toHaveValue("fixture-password");

  await dialog.getByText("ChatGPT (SIWC)", { exact: true }).click();
  await expect(dialog.getByRole("radio", { name: "ChatGPT (SIWC)", exact: true })).toBeChecked();
  await open.click();
  const add = panel.getByRole("button", { name: "Добавить тестовую учётную запись", exact: true });
  await expect(name).toBeFocused();
  await expect(add).toBeDisabled();
  await expect(email).toHaveValue("fixture@example.test");
  await name.fill("Test account");
  await dialog.getByText("Excel / Basis Points", { exact: true }).click();
  await expect(dialog.getByRole("radio", { name: "Excel / Basis Points", exact: true })).toBeChecked();
  await expect(name).toHaveCount(0);
  await open.click();
  await expect(name).toHaveValue("Test account");
  await expect(secret).toHaveValue("TESTFIXTURESECRET");
  await add.click();
  await expect(dialog).toBeHidden();
  const account = page.getByRole("article", { name: "Test account", exact: true });
  await expect(account).toHaveAttribute("data-in-pool", "false");
  await expect(account).toContainText("Excel / BPS");
  const actions = account.getByRole("button", { name: "Действия: Test account", exact: true });
  const readNotes = () => page.getByRole("dialog", { name: "Заметки", exact: true });
  await actions.click();
  await page.getByRole("menuitem", { name: "Заметки", exact: true }).click();
  await expect(readNotes().getByLabel("Почта", { exact: true })).toBeFocused();
  await expect(readNotes().getByLabel("Пароль", { exact: true })).toHaveValue("fixture-password");
  await expect(readNotes().getByLabel("Телефон", { exact: true })).toHaveValue("+12025550100");
  await readNotes().getByLabel("Телефон", { exact: true }).fill("+12025550101");
  await page.keyboard.press("Escape");
  await expect(actions).toBeFocused();
  await actions.click();
  await page.getByRole("menuitem", { name: "Войти заново", exact: true }).click();
  const reauth = page.getByRole("dialog", { name: "Войти заново", exact: true });
  await expect(reauth.getByRole("radio", { name: "Excel / Basis Points", exact: true })).toBeChecked();
  await expect(reauth.getByRole("radio", { name: "Codex", exact: true })).toBeDisabled();
  await expect(reauth.getByLabel("Телефон", { exact: true })).toHaveValue("+12025550101");
  await reauth.getByRole("button", { name: "Открыть форму", exact: true }).click();
  await expect(reauth.getByLabel("Секрет 2FA", { exact: true })).toHaveValue("TESTFIXTURESECRET");
  await reauth.getByRole("button", { name: "Подтвердить тестовый вход", exact: true }).click();
  await expect(account).toHaveCount(1);
  await actions.click();
  await page.getByRole("menuitem", { name: "Заметки", exact: true }).click();
  await expect(readNotes().getByLabel("Телефон", { exact: true })).toHaveValue("+12025550101");
  await page.keyboard.press("Escape");
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))).not.toMatch(/fixture-password|TESTFIXTURESECRET/);

  const controls = page.locator(".owner-connection-controls:visible");
  const group = controls.getByRole("button", { name: "По подписке", exact: true });
  await group.click();
  await expect(group).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".owner-connection-plan-heading")).toHaveText(["Plus 2", "Неизвестно 1"]);
  const plan = controls.getByRole("combobox", { name: "Подписка", exact: true });
  await plan.click();
  await page.getByRole("option", { name: "Неизвестно", exact: true }).click();
  await expect(plan).toHaveText("Подписка: Неизвестно");
  await expect(page.locator(".owner-resource-grid:visible article")).toHaveCount(1);
  await expect(account).toBeVisible();
  expect(external).toEqual([]);
});

test("preview sign-in link opens only the local form and an expired attempt can restart", async ({ page }) => {
  await page.clock.install();
  await page.addInitScript(() => {
    let text = "";
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: async (value: string) => { text = value; }, readText: async () => text },
    });
  });
  await page.goto("/admin/connections");
  await page.getByRole("button", { name: "Войти", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await dialog.getByText("ChatGPT (SIWC)", { exact: true }).click();
  await dialog.getByRole("button", { name: "Скопировать тестовую ссылку входа", exact: true }).click();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied).toBe(new URL("/admin/connections?previewSignIn=siwc", page.url()).href);
  await page.goto(copied);
  await expect(dialog.getByRole("radio", { name: "ChatGPT (SIWC)", exact: true })).toBeChecked();
  const name = dialog.getByRole("textbox", { name: "Имя", exact: true });
  await expect(name).toBeFocused();
  await name.fill("Retry fixture");
  await page.clock.fastForward(15 * 60_000);
  await expect(dialog.getByRole("status")).toHaveText("Время на вход истекло.");
  await expect(name).toHaveCount(0);
  await dialog.getByRole("button", { name: "Начать заново", exact: true }).click();
  await expect(name).toHaveValue("Retry fixture");
});

test("preview automation can be created, edited, disabled and removed", async ({ page }, testInfo) => {
  await page.goto("/admin/connections?tab=automations");
  const empty = page.getByRole("heading", { name: "Нет автоматизаций", exact: true });
  const previewNote = page.getByText("Правила в превью не отправляют запросы и не сбрасывают квоты.", { exact: true });
  const add = page.getByRole("button", { name: "Добавить автоматизацию", exact: true });
  await expect(empty).toBeVisible();
  await expect(page.getByText("Добавьте правило для отсчёта или сброса квоты.", { exact: true })).toBeVisible();
  await expect(previewNote).toBeHidden();
  await expect(add).toHaveCount(1);
  await page.screenshot({ path: testInfo.outputPath("automations-empty.png"), animations: "disabled" });

  await add.click();
  const form = page.getByRole("dialog");
  const save = form.getByRole("button", { name: "Сохранить", exact: true });
  await expect(form.getByRole("combobox", { name: "Модель", exact: true })).toContainText("demo-gpt");
  await save.click();
  const countdown = page.getByRole("article", { name: "Запустить отсчёт квоты", exact: true });
  await expect(countdown).toContainText("После восстановления основной квоты");
  await expect(countdown).toContainText("demo-gpt");
  await expect(empty).toBeHidden();
  await expect(previewNote).toBeVisible();

  await add.click();
  await form.getByLabel("Имя", { exact: true }).fill("Недельный резерв");
  await form.getByRole("combobox", { name: "Тип", exact: true }).click();
  await page.getByRole("option", { name: "Сбросить недельную квоту", exact: true }).click();
  await expect(form.getByRole("combobox", { name: "Модель", exact: true })).toHaveCount(0);
  await form.getByRole("combobox", { name: "Когда сбрасывать", exact: true }).click();
  await page.getByRole("option", { name: "При достижении порога квоты", exact: true }).click();
  const percent = form.getByRole("spinbutton", { name: "Остаток недельной квоты (%)" });
  await percent.fill("101");
  await expect(save).toBeDisabled();
  await percent.fill("15");
  await form.getByRole("combobox", { name: "Учётные записи", exact: true }).click();
  await page.getByRole("option", { name: "Выбранные учётные записи", exact: true }).click();
  await expect(save).toBeDisabled();
  await form.getByRole("checkbox", { name: "Code account", exact: true }).check();
  await save.click();

  const rule = page.getByRole("article", { name: "Недельный резерв", exact: true });
  await expect(rule).toContainText("15% или меньше");
  await expect(rule).toContainText("Code account");
  const enabled = rule.getByRole("switch");
  await expect(enabled).toBeChecked();
  await enabled.uncheck();
  await rule.getByRole("button", { name: "Редактировать автоматизацию" }).click();
  await expect(percent).toHaveValue("15");
  await percent.fill("5");
  await save.click();
  await expect(rule).toContainText("5% или меньше");
  await expect(enabled).not.toBeChecked();

  await page.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await page.getByRole("button", { name: "Автоматизация", exact: true }).click();
  await expect(rule).toBeVisible();
  await rule.getByRole("button", { name: "Действия: Недельный резерв", exact: true }).click();
  await page.getByRole("menuitem", { name: "Удалить автоматизацию", exact: true }).click();
  await form.getByRole("button", { name: "Удалить автоматизацию", exact: true }).click();
  await expect(rule).toHaveCount(0);
  await expect(countdown).toBeVisible();
  await expect(empty).toBeHidden();
  await countdown.getByRole("button", { name: "Действия: Запустить отсчёт квоты", exact: true }).click();
  await page.getByRole("menuitem", { name: "Удалить автоматизацию", exact: true }).click();
  await form.getByRole("button", { name: "Удалить автоматизацию", exact: true }).click();
  await expect(empty).toBeVisible();
  await expect(previewNote).toBeHidden();
});
