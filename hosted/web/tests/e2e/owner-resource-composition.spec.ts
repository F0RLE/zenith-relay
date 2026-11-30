import { expect, test } from "@playwright/test";

test("Connection actions stay in their own section and source intake stays beside search", async ({ page }, testInfo) => {
  await page.goto("/admin/connections");
  const toolbar = page.locator(".owner-connection-toolbar:visible");
  const header = page.locator("header.owner-section-header:visible");
  const search = toolbar.getByRole("searchbox");
  async function actionBesideSearch(label: string) {
    const options = { name: label, exact: true };
    const action = toolbar.getByRole("button", options);
    await expect(page.getByRole("button", options)).toHaveCount(1);
    await expect(header.getByRole("button", options)).toHaveCount(0);
    await expect(action).toBeVisible();
    await expect(action).toHaveClass(/\bprimary\b/);
    await expect(action).toHaveAttribute("aria-haspopup", "dialog");
    const [actionBox, searchBox] = await Promise.all([action.boundingBox(), search.boundingBox()]);
    expect(actionBox!.x).toBeGreaterThanOrEqual(searchBox!.x + searchBox!.width);
    expect(actionBox!.y).toBeCloseTo(searchBox!.y);
    expect(actionBox!.height).toBeCloseTo(searchBox!.height);
    expect(searchBox!.width).toBeGreaterThanOrEqual(120);
    const width = page.viewportSize()!.width;
    if (width <= 639) expect(actionBox!.height).toBe(44);
    if (width <= 540) {
      expect(actionBox!.width).toBe(44);
      await expect(action.getByText(label)).toBeHidden();
    } else if (width === 1440) {
      await expect(action.getByText(label)).toBeVisible();
    }
    expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    expect(await toolbar.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    return action;
  }

  const signIn = header.getByRole("button", { name: "Войти", exact: true });
  await expect(signIn).toBeVisible();
  await expect(toolbar.getByRole("button", { name: "Войти", exact: true })).toHaveCount(0);
  await header.getByRole("button", { name: "Источники API", exact: true }).click();
  await expect(signIn).toHaveCount(0);
  const add = await actionBesideSearch("Добавить источник");
  const filter = toolbar.getByRole("combobox");
  const filterText = filter.getByText("Все состояния", { exact: true });
  expect(await filterText.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  const refresh = toolbar.getByRole("button", { name: "Обновить подключения", exact: true });
  expect((await filter.boundingBox())!.y).toBeCloseTo((await refresh.boundingBox())!.y);
  await page.screenshot({ path: testInfo.outputPath("api-source-toolbar.png"), animations: "disabled" });
  await add.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Добавить API-подключение", exact: true });
  await expect(dialog.getByLabel("Имя", { exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(add).toBeFocused();
});

test("Connection trash uses Desktop toolbar and cards", async ({ page }, testInfo) => {
  await page.goto("/admin/connections");
  const trashTab = page.getByRole("button", { name: "Корзина", exact: true });
  const accountsTab = page.getByRole("button", { name: "Учётные записи", exact: true });
  const toolbar = page.locator(".owner-trash-toolbar");
  const search = toolbar.getByRole("searchbox");
  const all = toolbar.getByRole("checkbox");
  const refresh = toolbar.getByRole("button", { name: "Обновить подключения", exact: true });
  const empty = page.getByRole("status").filter({ hasText: "Корзина пуста" });
  const add = page.getByRole("button", { name: "Добавить источник", exact: true });

  await trashTab.click();
  await expect(empty).toBeVisible();
  await expect(empty).toHaveCSS("border-top-width", "0px");
  await expect(page.locator(".owner-resource-summary:visible")).toHaveCount(0);
  await expect(page.getByRole("main").getByRole("combobox")).toHaveCount(0);
  await expect(add).toHaveCount(0);
  await expect(all).toBeDisabled();
  await expect(refresh).toBeDisabled();
  const [barBox, searchBox, refreshBox] = await Promise.all([toolbar.boundingBox(), search.boundingBox(), refresh.boundingBox()]);
  expect(searchBox!.width).toBeGreaterThan(barBox!.width - 115);
  expect(refreshBox!.x + refreshBox!.width).toBeCloseTo(barBox!.x + barBox!.width, 0);
  await page.screenshot({ path: testInfo.outputPath("trash-empty.png") });

  await accountsTab.click();
  const code = page.getByRole("article", { name: "Code account", exact: true });
  const text = page.getByRole("article", { name: "Text account", exact: true });
  for (const card of [code, text]) {
    await card.getByRole("button", { name: /^Действия:/ }).click();
    await page.getByRole("menuitem", { name: "В корзину", exact: true }).click();
    await expect(card).toHaveCount(0);
  }
  await trashTab.click();
  await expect(code.locator("time")).toHaveText(/^Удалено: /);
  await expect(text.locator("time")).toHaveText(/^Удалено: /);
  const actions = code.getByRole("button");
  await expect(actions).toHaveCount(2);
  const boxes = await actions.evaluateAll(buttons => buttons.map(button => {
    const { width, height } = button.getBoundingClientRect();
    return { width, height };
  }));
  expect(boxes[0]!.width).toBeCloseTo(boxes[1]!.width, 0);
  expect(boxes.every(box => box.height >= 44)).toBe(true);
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("trash-filled.png") });

  await search.fill("missing");
  await expect(page.getByRole("status")).toHaveText("Подключений не найдено");
  await search.fill("Code");
  await expect(text).toHaveCount(0);
  await all.check();
  const bulk = page.locator(".owner-trash-bulk");
  await bulk.getByRole("button", { name: "Восстановить", exact: true }).click();
  await expect(search).toBeFocused();
  await search.clear();
  await expect(code).toHaveCount(0);
  await expect(text).toBeVisible();
  const remove = text.getByRole("button", { name: "Удалить навсегда", exact: true });
  await remove.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Удалить навсегда", exact: true });
  await expect(dialog.getByRole("button", { name: "Отмена", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(remove).toBeFocused();
  await remove.click();
  await dialog.getByRole("button", { name: "Да, удалить", exact: true }).click();
  await expect(empty).toBeVisible();
  await expect(search).toBeFocused();
  await accountsTab.click();
  await expect(code).toHaveAttribute("data-status", "idle");
  await expect(text).toHaveCount(0);
});

test("Pool matches Desktop summary, centered metrics and three equal footer actions", async ({ page }, testInfo) => {
  await page.goto("/admin/pools");
  const controls = page.locator(".owner-resource-controls:visible");
  const card = page.getByRole("article", { name: "Code account", exact: true });
  await expect(card).toBeVisible();
  await expect(controls.locator(".owner-resource-summary dd")).toHaveText(["3", "3", "0", "1"]);
  await expect(controls.locator(".owner-resource-economics dd")).toHaveText(["100 $", "≈11,6 $", "≈200 %"]);
  await expect(card.locator("header .resource-menu-trigger")).toHaveCount(0);
  await expect(card.locator("footer").getByRole("button")).toHaveCount(3);
  const widths = await card.locator("footer > *").evaluateAll(items => items.map(item => item.getBoundingClientRect().width));
  expect(Math.max(...widths) - Math.min(...widths)).toBeLessThan(1);
  const centers = await controls.locator(".owner-resource-summary > div, .owner-resource-economics > div").evaluateAll(cells => cells.map(cell => {
    const box = cell.getBoundingClientRect(), label = cell.querySelector("dt")!.getBoundingClientRect(), value = cell.querySelector("dd")!.getBoundingClientRect();
    return Math.abs((label.left + value.right) / 2 - (box.left + box.right) / 2);
  }));
  expect(Math.max(...centers)).toBeLessThan(1);
  const toggle = controls.getByRole("button", { name: "Показать расчёты аккаунтов", exact: true });
  await toggle.click();
  await expect(controls.locator(".owner-resource-economics")).toHaveCount(0);
  await expect(card.locator(".owner-account-values")).toHaveCount(0);
  await expect(card.getByRole("meter")).toHaveCount(2);
  await toggle.click();
  await expect(card.locator(".owner-account-values")).toBeVisible();
  const edit = card.getByRole("button", { name: "Редактировать Code account", exact: true });
  await expect(edit).toHaveAttribute("aria-haspopup", "dialog");
  await edit.click();
  await expect(page.getByRole("dialog", { name: "Настройки участника", exact: true })).toBeVisible();
  await expect(page.getByRole("tab", { name: "Модели", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(edit).toBeFocused();
  await page.screenshot({ path: testInfo.outputPath("pool-desktop-composition.png"), fullPage: true });
});

test("totals describe saved membership, not the search result or API-provider usage", async ({ page }) => {
  await page.goto("/admin/pools");
  const controls = page.locator(".owner-resource-controls:visible");
  const total = controls.locator(".owner-resource-economics dd").first();
  await expect(total).toHaveText("100 $");
  await controls.getByRole("button", { name: "Поиск сохранённых подключений", exact: true }).click();
  await controls.getByRole("searchbox").fill("Text");
  await expect(page.locator(".owner-resource-grid:visible article")).toHaveCount(1);
  await expect(total).toHaveText("100 $");
  await page.getByRole("article", { name: "Text account", exact: true }).getByRole("button", { name: "Убрать из пула", exact: true }).click();
  await expect(total).toHaveText("10 $");
  await expect(controls.locator(".owner-resource-summary dd").first()).toHaveText("2");
});
