import { expect, test } from "@playwright/test";
import type { Locator, Page } from "@playwright/test";
import { chooseKeyAction, keyGroup, keyMenu } from "./key-actions";

test.beforeEach(async ({ page }) => {
  await page.goto("/app/keys");
  await expect(page.getByRole("heading", { name: "API-ключи", exact: true })).toBeVisible();
});

test("phone header keeps key creation and the guide on the same row", async ({ page }, info) => {
  test.skip(!info.project.name.startsWith("mobile"), "Phone header.");
  const header = page.locator(".api-keys-page > .page-heading");
  const create = header.getByRole("button", { name: "Создать ключ", exact: true });
  const guide = header.getByRole("link", { name: /Как использовать ключ/ });
  await expect(guide.locator("span:visible")).toHaveText(page.viewportSize()!.width <= 380 ? "Как использовать" : "Как использовать ключ");
  await page.evaluate(() => document.fonts.ready);
  const action = (await create.boundingBox())!, link = (await guide.boundingBox())!, frame = (await header.boundingBox())!;
  expect(link.y).toBeCloseTo(action.y);
  expect(link.x).toBeGreaterThan(action.x + action.width);
  expect(link.x + link.width).toBeLessThanOrEqual(frame.x + frame.width);
  expect(Math.min(link.height, action.height)).toBeGreaterThanOrEqual(44);
});

async function simplifiedEditor(form: Locator) {
  await expect(form.getByRole("checkbox")).toHaveCount(0);
  await expect(form.locator("fieldset")).toHaveCount(0);
  await expect(form).not.toContainText("Разрешённые модели");
  await expect(form).not.toContainText("Пустые лимит и срок");
  await expect(form).not.toContainText("Дневной лимит сбрасывается");
}

async function expectEditorControlsInOneRow(form: Locator) {
  const boxes = await form.locator(".key-editor-fields input, .key-editor-actions > button").evaluateAll(
    controls => controls.map(control => control.getBoundingClientRect().toJSON()),
  );
  expect(boxes).toHaveLength(5);
  for (let i = 1; i < boxes.length; i++) {
    expect(Math.abs(boxes[i].bottom - boxes[0].bottom)).toBeLessThan(1);
    expect(boxes[i].left).toBeGreaterThanOrEqual(boxes[i - 1].right);
  }
}

async function inlineLayout(page: Page) {
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await page.evaluate(() => document.body.style.overflow)).not.toBe("hidden");
  expect(await page.locator(".api-keys-page").evaluate(element => {
    const parent = element.getBoundingClientRect();
    return element.scrollWidth <= element.clientWidth && Array.from(element.querySelectorAll(".key-row, .key-editor, input, .resource-menu-trigger, .key-confirmation, .key-reveal")).every(item => {
      const bounds = item.getBoundingClientRect();
      // A long input value scrolls inside its field; its outer box must still fit.
      return (item instanceof HTMLInputElement || item.scrollWidth <= item.clientWidth + 1)
        && bounds.left >= parent.left - 1 && bounds.right <= parent.right + 1;
    });
  })).toBe(true);
}

async function sortKeys(page: Page, field: string, label: string, direction = "ascending") {
  const mobile = page.getByRole("combobox", { name: "Сортировка ключей" });
  const policy = ["dailyLimit", "expires"].includes(field);
  if (await mobile.isVisible() || policy) {
    await (await mobile.isVisible() ? mobile : page.getByRole("combobox", { name: "Ограничения" })).click();
    await page.getByRole("option", { name: `${label} · ${direction === "ascending" ? "по возрастанию" : "по убыванию"}`, exact: true }).click();
  } else {
    const column = page.getByRole("columnheader", { name: field === "name" ? "API-ключ" : field === "lastRequestAt" ? `${label} (UTC)` : label, exact: true });
    if (await column.getAttribute("aria-sort") !== direction) await column.getByRole("button").click();
    if (await column.getAttribute("aria-sort") !== direction) await column.getByRole("button").click();
    await expect(column).toHaveAttribute("aria-sort", direction);
  }
}

test("keys use aligned table columns, distinct sort icons and responsive rows", async ({ page }, testInfo) => {
  const rows = page.locator(".key-row");
  const table = page.getByRole("table", { name: "API-ключи", exact: true });
  await expect(table).toBeVisible();
  const frame = page.locator(".keys-list");
  await expect(frame).toHaveClass(/table-shell/);
  await expect(frame).toHaveCSS("border-radius", "12px");
  for (const side of ["top", "right", "bottom", "left"]) {
    await expect(frame).toHaveCSS(`border-${side}-width`, "1px");
    await expect(frame).toHaveCSS(`border-${side}-style`, "solid");
  }
  await expect(frame).toHaveCSS("overflow", "hidden");
  await expect(table.locator("tbody").last().locator("tr").last().locator("td").first()).toHaveCSS("border-bottom-width", "0px");
  await expect(rows).toHaveCount(3);
  await expect(page.locator(".key-card, .key-list")).toHaveCount(0);
  await expect(table.getByText("Модели", { exact: true })).toHaveCount(0);
  await expect(rows.first().locator(".key-policy")).toHaveText("По настройкам проекта");
  await expect(rows.first().locator(".key-last time")).toHaveAttribute("datetime", "2026-10-20T14:31:45.000Z");
  await expect(rows.first().getByRole("button")).toHaveCount(1);
  await expect(keyMenu(rows.first())).toHaveAccessibleName("Действия: Editor");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(rows.first()).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(rows.first()).toHaveCSS("border-radius", "0px");
  const bounds = (await rows.first().boundingBox())!;
  if (await table.locator("thead").isVisible()) {
    await expect(table.getByRole("columnheader")).toHaveText(["API-ключ", "Статус", "Ограничения", "Последний запрос (UTC)", "Действия"]);
    expect(bounds.height).toBeLessThanOrEqual(72);
    expect(await table.evaluate(element => {
      const headers = Array.from(element.querySelectorAll("th"));
      const cells = Array.from(element.querySelector(".key-row")!.children);
      return cells.every((cell, index) => {
        const header = headers[index]!.getBoundingClientRect(), value = cell.getBoundingClientRect();
        return Math.abs(header.x + header.width / 2 - value.x - value.width / 2) < 1
          && getComputedStyle(cell).textAlign === (index === cells.length - 1 ? "end" : "start")
          && value.y === cells[0]!.getBoundingClientRect().y;
      });
    })).toBe(true);
    await expect(rows.first().locator(".key-cell-label").first()).toBeHidden();
  } else {
    expect(bounds.height).toBeLessThan(280);
    await expect(page.getByRole("combobox", { name: "Сортировка ключей" })).toBeVisible();
    for (const label of await rows.first().locator(".key-cell-label").all()) await expect(label).toBeVisible();
  }
  await inlineLayout(page);
  await page.screenshot({ path: testInfo.outputPath("keys-list.png") });
  if (testInfo.project.name.startsWith("desktop")) {
    for (const width of [1307, 1366, 1440, 1920]) {
      await page.setViewportSize({ width, height: 1000 });
      await expect(table.locator("thead")).toBeVisible();
      await inlineLayout(page);
      expect(await table.locator("th, .key-row > td").evaluateAll(cells => cells.every(cell => cell.scrollWidth <= cell.clientWidth + 1))).toBe(true);
      await expect(table.locator('.key-sort [data-icon="sort"]')).toHaveCount(3);
      const sortSpacing = await table.locator(".key-sort").evaluateAll(buttons => buttons.map(button => {
        const control = button.getBoundingClientRect(), icon = button.querySelector("svg")!.getBoundingClientRect();
        const range = document.createRange();
        range.selectNode(button.firstChild!);
        const text = range.getBoundingClientRect();
        return { left: text.left - control.left, right: control.right - icon.right, gap: icon.left - text.right };
      }));
      for (const spacing of sortSpacing) {
        expect(spacing.left).toBeGreaterThanOrEqual(11);
        expect(spacing.right).toBeGreaterThanOrEqual(11);
        expect(spacing.gap).toBeCloseTo(6, 0);
      }
      if (width === 1440) await page.screenshot({ path: testInfo.outputPath("keys-wide-table.png") });
    }
    const byName = table.getByRole("columnheader", { name: "API-ключ", exact: true });
    await byName.getByRole("button").focus();
    await page.keyboard.press("Enter");
    await expect(byName).toHaveAttribute("aria-sort", "ascending");
    await expect(byName.locator('[data-icon="arrow-up"]')).toHaveCount(1);
    await expect(byName.getByRole("button")).toHaveCSS("outline-style", "none");
    await expect(byName.getByRole("button")).toHaveCSS("outline-width", "0px");
    await page.keyboard.press("Space");
    await expect(byName).toHaveAttribute("aria-sort", "descending");
    await expect(byName.locator('[data-icon="arrow-down"]')).toHaveCount(1);
  }
});

test("compact key rows group identity and align policies without stranded fields", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Explicit viewport coverage runs once; interaction tests cover all projects.");
  for (const width of [1280, 1152, 1024, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 1000 });
    const row = page.locator(".key-row").first();
    const name = (await row.locator(".key-identity h2").boundingBox())!;
    const token = (await row.locator(".key-token").boundingBox())!;
    expect(Math.abs(name.x - token.x)).toBeLessThan(1);
    expect(token.y - name.y - name.height).toBeCloseTo(2, 0);
    const details = await row.locator(".key-policy-cell, .key-last").evaluateAll(cells => cells.map(cell => cell.getBoundingClientRect().top));
    expect(Math.max(...details) - Math.min(...details)).toBeLessThan(1);
    expect((await row.boundingBox())!.height).toBeLessThan(width === 1280 ? 145 : 260);
    await inlineLayout(page);
    await page.screenshot({ path: testInfo.outputPath(`keys-compact-${width}.png`) });
  }
  await page.setViewportSize({ width: 390, height: 844 });
  const sort = page.getByRole("combobox", { name: "Сортировка ключей", exact: true });
  await expect(sort).not.toHaveJSProperty("tagName", "SELECT");
  const row = page.locator(".key-row").first();
  const before = await row.boundingBox();
  await sort.click();
  await expect(page.getByRole("listbox")).toBeVisible();
  await expect(page.getByRole("option", { name: /Модели/ })).toHaveCount(0);
  expect(await row.boundingBox()).toEqual(before);
  const menu = (await page.getByRole("listbox").boundingBox())!;
  expect(menu.x).toBeGreaterThanOrEqual(8);
  expect(menu.x + menu.width).toBeLessThanOrEqual(382);
  expect(menu.y + menu.height).toBeLessThanOrEqual(836);
  await page.keyboard.press("Escape");
  await expect(sort).toBeFocused();
});

test("sort header hover fills its cell and follows the frame corners", async ({ page }, testInfo) => {
  test.skip(!testInfo.project.name.startsWith("desktop"), "Narrow layouts do not show the table header.");
  await page.setViewportSize({ width: 1440, height: 1000 });
  const frame = page.locator(".keys-list");
  await expect(frame).toHaveCSS("border-radius", "12px");
  await expect(frame).toHaveCSS("overflow", "hidden");
  for (const label of ["API-ключ", "Последний запрос (UTC)"]) {
    const cell = page.getByRole("columnheader", { name: label, exact: true });
    const button = cell.getByRole("button");
    await button.hover();
    await expect(button).toHaveCSS("border-radius", "0px");
    await expect(button).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    const parent = (await cell.boundingBox())!;
    const control = (await button.boundingBox())!;
    expect(Math.abs(parent.x - control.x)).toBeLessThan(1);
    expect(Math.abs(parent.y - control.y)).toBeLessThan(1);
    expect(Math.abs(parent.width - control.width)).toBeLessThan(1);
    expect(parent.height - control.height).toBeLessThanOrEqual(1);
    await expect(page.getByRole("tooltip")).toBeVisible();
    if (label === "API-ключ") await frame.screenshot({ path: testInfo.outputPath("keys-header-flush-corners.png"), animations: "disabled" });
  }
});

test("sort hints use Relay styling above the header and follow the next sorting direction", async ({ page }, testInfo) => {
  test.skip(!testInfo.project.name.startsWith("desktop"), "Narrow layouts use the sort selector instead of column headers.");
  await page.setViewportSize({ width: 1440, height: 1000 });
  const header = page.getByRole("columnheader", { name: "Последний запрос (UTC)", exact: true });
  const trigger = header.getByRole("button");
  const hint = page.getByRole("tooltip");
  await expect(page.locator(".key-sort[title]")).toHaveCount(0);
  await trigger.hover();
  await expect(hint).toHaveText("Сортировать по возрастанию");
  await expect(hint).toHaveClass(/hosted-tooltip/);
  await expect(hint).toHaveAttribute("data-placement", "top");
  await expect(hint).toHaveCSS("opacity", "1");
  await expect(hint).toHaveCSS("pointer-events", "none");
  expect(await hint.evaluate(element => element.matches(":popover-open"))).toBe(true);
  await expect(trigger).toHaveAttribute("aria-describedby", (await hint.getAttribute("id"))!);
  const anchor = (await trigger.boundingBox())!, bounds = (await hint.boundingBox())!;
  expect(Math.abs(bounds.x + bounds.width / 2 - anchor.x - anchor.width / 2)).toBeLessThan(1);
  expect(anchor.y - bounds.y - bounds.height).toBeCloseTo(8, 0);
  expect(bounds.y).toBeGreaterThanOrEqual(8);
  expect(bounds.x).toBeGreaterThanOrEqual(8);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(1432);
  await page.screenshot({ path: testInfo.outputPath("keys-sort-tooltip.png") });

  await trigger.click();
  await expect(header).toHaveAttribute("aria-sort", "ascending");
  await expect(hint).toHaveCount(0);
  await page.mouse.move(0, 0);
  await trigger.hover();
  await expect(hint).toHaveText("Сортировать по убыванию");
  await page.keyboard.press("Escape");
  await expect(hint).toHaveCount(0);
  await page.keyboard.press("Tab");
  await page.keyboard.press("Shift+Tab");
  await expect(trigger).toBeFocused();
  await expect(hint).toHaveText("Сортировать по убыванию");
  await page.keyboard.press("Enter");
  await expect(header).toHaveAttribute("aria-sort", "descending");
  await expect(hint).toHaveText("Сортировать по возрастанию");
  await expect(hint).toHaveAttribute("data-placement", "top");
  await page.keyboard.press("Escape");
  await expect(hint).toHaveCount(0);
  await expect(trigger).not.toHaveAttribute("aria-describedby");
});

test("name and request-time sorting keep controls attached to the right key", async ({ page }, testInfo) => {
  const names = page.locator(".key-row h2");
  await sortKeys(page, "name", "Имя");
  await expect(names).toHaveText(["Bot", "Editor", "My project"]);
  await sortKeys(page, "name", "Имя", "descending");
  await expect(names).toHaveText(["My project", "Editor", "Bot"]);
  await sortKeys(page, "lastRequestAt", "Последний запрос", "descending");
  await expect(names).toHaveText(["Editor", "My project", "Bot"]);
  const editor = page.getByRole("row", { name: "Editor", exact: true });
  await chooseKeyAction(editor, "Отозвать");
  await sortKeys(page, "name", "Имя");
  await expect(page.getByRole("button", { name: "Да, отозвать", exact: true })).toHaveCount(0);
  await expect(editor).toHaveAttribute("data-revoked", "false");
  await chooseKeyAction(editor, "Изменить");
  await expect(page.getByRole("form", { name: "Настройки ключа" }).getByLabel("Название", { exact: true })).toHaveValue("Editor");
  await page.keyboard.press("Escape");
  await expect(keyMenu(editor)).toBeFocused();
  await inlineLayout(page);
  await page.screenshot({ path: testInfo.outputPath("keys-sorted.png") });
});

test("limit and expiry sorting is numeric and keeps inherited policies last", async ({ page }) => {
  for (const [name, limit, expires] of [["Editor", "10", "2030-02-01"], ["Bot", "2", "2029-01-01"]]) {
    await chooseKeyAction(page.getByRole("row", { name, exact: true }), "Изменить");
    const form = page.getByRole("form", { name: "Настройки ключа", exact: true });
    await form.getByLabel("Дневной лимит, USD", { exact: true }).fill(limit!);
    await form.getByLabel("Действует до", { exact: true }).fill(expires!);
    await form.getByRole("button", { name: "Сохранить", exact: true }).click();
  }
  const names = page.locator(".key-row h2");
  for (const [field, label] of [["dailyLimit", "Дневной лимит"], ["expires", "Срок действия"]]) {
    await sortKeys(page, field!, label!);
    await expect(names).toHaveText(["Bot", "Editor", "My project"]);
    await sortKeys(page, field!, label!, "descending");
    await expect(names).toHaveText(["Editor", "Bot", "My project"]);
  }
  const editor = page.getByRole("row", { name: "Editor", exact: true });
  await chooseKeyAction(editor, "Отозвать");
  await keyGroup(editor).getByRole("button", { name: "Да, отозвать", exact: true }).click();
  await sortKeys(page, "revoked", "Статус", "descending");
  await expect(names.first()).toHaveText("Editor");
  await expect(editor.getByRole("button")).toHaveCount(0);
  await inlineLayout(page);
});

test("revoke confirms in its own row, cancels safely and ignores accidental double clicks", async ({ page }, testInfo) => {
  const row = page.getByRole("row", { name: "Editor", exact: true });
  const other = page.getByRole("row", { name: "My project", exact: true });
  const arm = () => chooseKeyAction(row, "Отозвать");
  const group = keyGroup(row);
  await arm();
  await expect(row).toHaveAttribute("data-revoked", "false");
  await expect(group.getByRole("button", { name: "Отмена", exact: true })).toBeFocused();
  await expect(row.locator(".key-revoke-warning")).toHaveCount(0);
  await expect(row).not.toContainText("Новые запросы с этим ключом будут запрещены");
  await expect(group.getByRole("button", { name: "Да, отозвать", exact: true })).not.toHaveAttribute("aria-describedby");
  await inlineLayout(page);
  await page.screenshot({ path: testInfo.outputPath("keys-revoke-inline.png") });
  await group.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(keyMenu(row)).toBeFocused();
  await arm();
  await page.keyboard.press("Escape");
  await expect(keyMenu(row)).toBeFocused();
  await arm();
  await page.getByRole("heading", { name: "API-ключи", exact: true }).click();
  await expect(group.getByRole("button", { name: "Да, отозвать", exact: true })).toHaveCount(0);
  await arm();
  await chooseKeyAction(other, "Отозвать");
  await expect(page.getByRole("button", { name: "Да, отозвать", exact: true })).toHaveCount(1);
  await expect(keyGroup(other).getByRole("button", { name: "Да, отозвать", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await keyMenu(row).click();
  await page.getByRole("menuitem", { name: "Отозвать", exact: true }).dblclick();
  await expect(row).toHaveAttribute("data-revoked", "false");
  await arm(); // A second click outside the menu may have dismissed confirmation.
  await group.getByRole("button", { name: "Да, отозвать", exact: true }).press("Enter");
  await expect(row).toHaveAttribute("data-revoked", "true");
  await expect(row.locator(".status-badge")).toHaveText("Отозван");
  await expect(row.getByRole("heading", { name: "Editor", exact: true })).toBeFocused();
  await expect(row.getByRole("button")).toHaveCount(0);
  await expect(other).toHaveAttribute("data-revoked", "false");
  await inlineLayout(page);
});

test("pause and enable the same key inline without changing other rows", async ({ page }, testInfo) => {
  const row = page.getByRole("row", { name: "Editor", exact: true });
  const other = page.getByRole("row", { name: "My project", exact: true });
  const mask = await row.locator(".key-token").textContent();
  const last = await row.locator("time").getAttribute("datetime");
  const badge = row.locator(".status-badge");
  const activeColor = await badge.evaluate(element => getComputedStyle(element).color);
  await chooseKeyAction(row, "Приостановить");
  await expect(badge).toHaveText("На паузе");
  await expect(badge).toHaveAttribute("data-status", "paused");
  await expect(badge).not.toHaveCSS("color", activeColor);
  await expect(keyMenu(row)).toBeFocused();
  await expect(other.locator(".status-badge")).toHaveAttribute("data-status", "active");
  await expect(row.getByRole("heading")).toHaveText("Editor");
  await expect(row.locator(".key-token")).toHaveText(mask!);
  await expect(row.locator("time")).toHaveAttribute("datetime", last!);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".key-confirmation")).toHaveCount(0);
  await inlineLayout(page);
  await sortKeys(page, "status", "Статус");
  await expect(page.locator(".key-row").last()).toHaveAccessibleName("Editor");
  await keyMenu(row).press("ArrowDown");
  await expect(page.getByRole("menuitem", { name: "Приостановить", exact: true })).toHaveCount(0);
  const enable = page.getByRole("menuitem", { name: "Включить", exact: true });
  await expect(enable).toBeVisible();
  const menu = (await page.getByRole("menu").boundingBox())!;
  const viewport = page.viewportSize()!;
  expect(menu.x).toBeGreaterThanOrEqual(8);
  expect(menu.x + menu.width).toBeLessThanOrEqual(viewport.width - 8);
  expect(menu.y + menu.height).toBeLessThanOrEqual(viewport.height - 8);
  await page.screenshot({ path: testInfo.outputPath("keys-paused.png"), animations: "disabled" });
  await enable.press("Enter");
  await expect(badge).toHaveText("Активен");
  await expect(badge).toHaveCSS("color", activeColor);
  await expect(keyMenu(row)).toBeFocused();
  await expect(page.locator(".key-row")).toHaveCount(3);
  await chooseKeyAction(row, "Приостановить");
  await chooseKeyAction(row, "Отозвать");
  await keyGroup(row).getByRole("button", { name: "Да, отозвать", exact: true }).click();
  await expect(badge).toHaveText("Отозван");
  await expect(keyMenu(row)).toHaveCount(0);
});

test("inline create validates fields and copies the key without rendering it, even on clipboard refusal", async ({ page }, testInfo) => {
  await page.evaluate(() => {
    let writes = 0, contents = "";
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
      writeText: async (text: string) => {
        if (++writes === 1) throw new DOMException("Test clipboard refusal", "NotAllowedError");
        contents = text;
      },
      readText: async () => contents,
    } });
  });
  const create = page.locator(".page-heading").getByRole("button", { name: "Создать ключ", exact: true });
  await create.click();
  const form = page.getByRole("form", { name: "Создать ключ", exact: true });
  await simplifiedEditor(form);
  await expect(form.getByLabel("Название", { exact: true })).toBeFocused();
  const submit = form.getByRole("button", { name: "Создать ключ", exact: true });
  await expect(submit).toBeDisabled();
  await form.getByLabel("Название", { exact: true }).fill("Проверка inline");
  await expect(submit).toBeEnabled();
  await form.getByLabel("Дневной лимит, USD", { exact: true }).fill("0");
  await submit.click();
  await expect(form).toBeVisible();
  await expect(page.locator(".key-row")).toHaveCount(3);
  await form.getByLabel("Дневной лимит, USD", { exact: true }).fill("12");
  await form.getByLabel("Действует до", { exact: true }).fill("2030-01-01");
  await inlineLayout(page);
  if (testInfo.project.name === "desktop-light") await expectEditorControlsInOneRow(form);
  await page.screenshot({ path: testInfo.outputPath("keys-create-inline.png") });
  await submit.click();
  const result = page.getByRole("region", { name: "Ключ создан", exact: true });
  const copy = result.getByRole("button", { name: "Скопировать", exact: true });
  const row = page.getByRole("row", { name: "Проверка inline", exact: true });
  await expect(result).toBeVisible();
  await expect(copy).toBeFocused();
  await expect(copy).toHaveClass(/primary-button/);
  await expect(create).toBeDisabled();
  await expect(result.getByRole("status")).toBeEmpty();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("");
  await inlineLayout(page);
  await page.screenshot({ path: testInfo.outputPath("keys-created.png"), animations: "disabled" });
  await copy.press("Enter");
  await expect(result.getByRole("status")).toHaveText("Не удалось скопировать. Попробуйте ещё раз.");
  await expect(copy).toBeFocused();
  await expect(result.locator("code, input, textarea")).toHaveCount(0);
  expect(await page.evaluate(() => document.body.outerHTML.includes("demo_not_a_real_key_"))).toBe(false);
  await inlineLayout(page);
  await copy.click();
  await expect(result.getByRole("status")).toHaveText("Скопировано.");
  await expect(result.getByRole("status")).toHaveCSS("clip-path", "inset(50%)");
  const titleId = await row.getByRole("heading").getAttribute("id");
  expect(await page.evaluate(async id => {
    const value = await navigator.clipboard.readText();
    return value === `demo_not_a_real_key_${id}` && !document.body.outerHTML.includes(value);
  }, titleId!.replace("key-title-", ""))).toBe(true);
  await inlineLayout(page);
  await result.getByRole("button", { name: "Готово", exact: true }).click();
  await expect(result).toHaveCount(0);
  await expect(row.getByRole("heading", { name: "Проверка inline", exact: true })).toBeFocused();
  await expect(row.locator(".key-policy > span")).toHaveText(["$12,00/день", "До 01.01.2030"]);
  await expect(row.locator(".key-last time")).toHaveCount(0);
  await expect(row.locator(".key-last")).toContainText("Нет записанных запросов");
  await expect(page.getByText(/demo_not_a_real_key_/)).toHaveCount(0);
  expect(await page.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }))).not.toMatch(/Проверка inline|demo_not_a_real_key_/);
});

test("inline editing preserves cancel, filter scope and long key names", async ({ page }, testInfo) => {
  const row = page.getByRole("row", { name: "Editor", exact: true });
  const edit = keyMenu(row);
  await chooseKeyAction(row, "Изменить");
  await expect(edit).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("menu")).toHaveCount(0);
  const form = page.getByRole("form", { name: "Настройки ключа", exact: true });
  await simplifiedEditor(form);
  await expect(form.getByRole("heading")).toHaveCount(0);
  await expect(form).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(form).toHaveCSS("border-radius", "0px");
  if (testInfo.project.name.startsWith("desktop")) {
    for (const width of [1307, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      await inlineLayout(page);
      await expectEditorControlsInOneRow(form);
      expect((await form.locator("xpath=..").boundingBox())!.height).toBeLessThanOrEqual(112);
    }
  }
  await page.screenshot({ path: testInfo.outputPath("keys-edit-compact.png") });
  await expect(form.getByLabel("Название", { exact: true })).toHaveValue("Editor");
  await form.getByLabel("Название", { exact: true }).fill("Не сохранять");
  await form.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(edit).toBeFocused();
  await expect(row.getByRole("heading", { name: "Editor", exact: true })).toBeVisible();
  await chooseKeyAction(row, "Изменить");
  const longName = "ДлинноеИмяКлюча".repeat(5);
  await form.getByLabel("Название", { exact: true }).fill(longName);
  await form.getByLabel("Дневной лимит, USD", { exact: true }).fill("7");
  await inlineLayout(page);
  await page.screenshot({ path: testInfo.outputPath("keys-edit-inline.png") });
  await form.getByRole("button", { name: "Сохранить", exact: true }).click();
  await expect(form).toHaveCount(0);
  const updated = page.getByRole("row", { name: longName, exact: true });
  await expect(updated.locator(".key-policy")).toHaveText("$7,00/день");
  await expect(keyMenu(updated)).toBeFocused();
  await inlineLayout(page);
});

test("reissue confirms in its own row, cancels safely and ignores repeated activation", async ({ page }, testInfo) => {
  const row = page.getByRole("row", { name: "Editor", exact: true });
  const other = page.getByRole("row", { name: "My project", exact: true });
  const group = keyGroup(row);
  const reissue = () => chooseKeyAction(row, "Перевыпустить");
  const confirm = group.getByRole("button", { name: "Да, перевыпустить", exact: true });
  await reissue();
  await expect(group.getByRole("button", { name: "Отмена", exact: true })).toBeFocused();
  await expect(page.locator(".key-row")).toHaveCount(3);
  await expect(page.getByRole("form")).toHaveCount(0);
  await expect(row).not.toContainText("Старый ключ останется активным до отзыва.");
  await expect(row.locator(".key-reissue-note")).toHaveCount(0);
  await expect(confirm).not.toHaveAttribute("aria-describedby");
  await inlineLayout(page);
  await page.screenshot({ path: testInfo.outputPath("keys-reissue-confirm.png") });
  await group.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(keyMenu(row)).toBeFocused();
  await reissue();
  await page.keyboard.press("Escape");
  await expect(keyMenu(row)).toBeFocused();
  await reissue();
  await page.getByRole("heading", { name: "API-ключи", exact: true }).click();
  await expect(confirm).toHaveCount(0);
  await reissue();
  await chooseKeyAction(other, "Перевыпустить");
  await expect(confirm).toHaveCount(0);
  await expect(keyGroup(other).getByRole("button", { name: "Да, перевыпустить", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await reissue();
  await chooseKeyAction(other, "Отозвать");
  await expect(confirm).toHaveCount(0);
  await expect(keyGroup(other).getByRole("button", { name: "Да, отозвать", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(keyMenu(other)).toBeFocused();
  await keyMenu(row).press("ArrowDown");
  await expect(page.getByRole("menuitem", { name: "Изменить", exact: true })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("menuitem", { name: "Перевыпустить", exact: true })).toBeFocused();
  await page.keyboard.down("Enter");
  await expect(group.getByRole("button", { name: "Отмена", exact: true })).toBeFocused();
  await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  await expect(page.locator(".key-row")).toHaveCount(3);
  await page.keyboard.press("Escape");
  await keyMenu(row).click();
  await page.getByRole("menuitem", { name: "Перевыпустить", exact: true }).dblclick();
  await expect(page.locator(".key-row")).toHaveCount(3);
  if (!await confirm.isVisible()) await reissue();
  await expect(confirm).toBeVisible();
  await confirm.press("Enter");
  await expect(page.locator(".key-row")).toHaveCount(4);
  await expect(page.getByRole("region", { name: "Ключ создан", exact: true })).toBeVisible();
  await expect(row).toHaveAttribute("data-revoked", "false");
  await expect(other).toHaveAttribute("data-revoked", "false");
  await inlineLayout(page);
});

test("confirmed reissue preserves settings and the old key until a separate revoke", async ({ page }) => {
  const original = page.getByRole("row", { name: "Editor", exact: true });
  const oldMask = await original.locator(".key-token").textContent();
  await chooseKeyAction(original, "Изменить");
  const form = page.getByRole("form", { name: "Настройки ключа", exact: true });
  await form.getByLabel("Дневной лимит, USD", { exact: true }).fill("17");
  await form.getByLabel("Действует до", { exact: true }).fill("2031-02-03");
  await form.getByRole("button", { name: "Сохранить", exact: true }).click();
  await chooseKeyAction(original, "Перевыпустить");
  await expect(page.locator(".key-row")).toHaveCount(3);
  await expect(page.getByRole("form")).toHaveCount(0);
  await inlineLayout(page);
  await keyGroup(original).getByRole("button", { name: "Да, перевыпустить", exact: true }).click();
  await expect(page.locator(".key-row")).toHaveCount(4);
  await expect(original).toHaveAttribute("data-revoked", "false");
  await expect(original.locator(".key-token")).toHaveText(oldMask!);
  const replacement = page.getByRole("row", { name: "Editor · замена", exact: true });
  await expect(replacement).toHaveAttribute("data-revoked", "false");
  await expect(replacement.locator(".key-token")).not.toHaveText(oldMask!);
  await expect(replacement.locator(".key-policy > span")).toHaveText(["$17,00/день", "До 03.02.2031"]);
  await expect(replacement.locator(".key-last time")).toHaveCount(0);
  await expect(original.locator(".key-last time")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "Создать ключ", exact: true })).toBeDisabled();
  const result = page.getByRole("region", { name: "Ключ создан", exact: true });
  await expect(result.locator("code, input, textarea")).toHaveCount(0);
  await expect(result.getByRole("button", { name: "Скопировать", exact: true })).toBeFocused();
  for (const menu of [keyMenu(original), keyMenu(replacement)]) {
    await menu.click();
    await expect(page.getByRole("menuitem", { name: "Перевыпустить", exact: true })).toBeDisabled();
    await page.keyboard.press("Escape");
  }
  await result.getByRole("button", { name: "Готово", exact: true }).click();
  await expect(result).toHaveCount(0);
  await expect(replacement.getByRole("heading")).toBeFocused();
  await expect(page.getByText(/demo_not_a_real_key_/)).toHaveCount(0);
  expect(await page.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }))).not.toMatch(/demo_not_a_real_key_/);
  await chooseKeyAction(original, "Отозвать");
  await keyGroup(original).getByRole("button", { name: "Да, отозвать", exact: true }).click();
  await expect(original).toHaveAttribute("data-revoked", "true");
  await expect(replacement).toHaveAttribute("data-revoked", "false");
  await expect(page.getByRole("dialog")).toHaveCount(0);
});
