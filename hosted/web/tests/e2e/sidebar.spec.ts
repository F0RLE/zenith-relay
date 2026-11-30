import { expect, test, type Locator, type Page } from "@playwright/test";

test("the cabinet logo is a link back to the landing page", async ({ page }) => {
  await page.goto("/app/usage");
  const sidebar = page.locator(".relay-sidebar");
  const logo = sidebar.getByRole("link", { name: "Relay Hosted, главная", exact: true });
  const mobile = page.viewportSize()!.width < 640;
  if (mobile) await page.getByRole("button", { name: "Меню", exact: true }).click();
  // Opening the drawer places the logo under the old menu-button coordinates.
  // Move the mouse away before checking the resting, rather than hovered, fill.
  await page.mouse.move(page.viewportSize()!.width - 1, 0);
  await expect(logo).toHaveAttribute("href", "/");
  await expect(logo).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(sidebar.locator(".sidebar-version, .sidebar-collapse")).toHaveCount(0);
  await expect(sidebar).not.toContainText(/Макет|без сервера|Подключение и помощь/);
  await expect(sidebar.locator(".sidebar-footer")).toHaveCount(0);
  await logo.click();
  await expect(page).toHaveURL(url => url.pathname === "/");
  await expect(page.locator(".landing-header")).toBeVisible();
});

test("the owner logo sits at the top and the default name fits", async ({ page }) => {
  const { width } = page.viewportSize()!;
  await page.goto("/admin/overview");
  if (width < 640) await page.getByRole("button", { name: "Меню", exact: true }).click();
  const sidebar = page.locator(".relay-sidebar");
  const logo = sidebar.getByRole("link", { name: "Relay Hosted, главная", exact: true });
  const name = logo.locator(".mode-picker-label");
  await expect(logo).toBeVisible();
  const panel = (await sidebar.boundingBox())!, link = (await logo.boundingBox())!;
  expect(link.y - panel.y).toBeLessThanOrEqual(12);
  expect(link.height).toBeGreaterThanOrEqual(44);
  if (width >= 640 && width < 1024) {
    await expect(name).toBeHidden();
  } else {
    await expect(name).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
    expect(await name.evaluate(label => label.scrollWidth <= label.clientWidth)).toBe(true);
  }
});

async function startSidebarDrag(page: Page) {
  const grip = page.locator(".hosted-sidebar-grip");
  const { x, y, width, height } = (await grip.boundingBox())!;
  const start = { x: x + width / 2, y: y + height / 2 };
  await page.mouse.move(start.x, start.y);
  await page.mouse.down();
  return start;
}

function gripMarkOpacity(grip: Locator) {
  return grip.evaluate(button => getComputedStyle(button, "::before").opacity);
}

test("the wide grip hides at rest in both states without delaying drag or keyboard focus", async ({ page }) => {
  const { width } = page.viewportSize()!;
  test.skip(width < 1024, "The edge grip is available on wide layouts.");
  await page.goto("/app/keys");
  const sidebar = page.locator(".relay-sidebar");
  const grip = sidebar.locator(".hosted-sidebar-grip");
  for (const expanded of [true, false]) {
    await expect(grip).toHaveAccessibleName(expanded ? "Свернуть меню" : "Развернуть меню");
    await expect.poll(() => gripMarkOpacity(grip)).toBe("0");
    for (const reducedMotion of ["no-preference", "reduce"] as const) {
      await page.emulateMedia({ reducedMotion });
      await grip.hover();
      expect(await grip.evaluate(button => getComputedStyle(button, "::before").transitionDelay)).toBe("0.28s");
      await expect.poll(() => gripMarkOpacity(grip)).toBe("1");
      await page.mouse.move(width - 1, 0);
      expect(await gripMarkOpacity(grip)).toBe("0");
    }

    const start = await startSidebarDrag(page);
    expect(await gripMarkOpacity(grip)).toBe("1");
    await page.mouse.move(start.x + (expanded ? 48 : -48), start.y);
    await expect.poll(() => gripMarkOpacity(grip)).toBe("1");
    await page.mouse.up();
    await expect.poll(() => gripMarkOpacity(grip)).toBe("0");

    await sidebar.getByRole("button", { name: "Профиль", exact: true }).focus();
    await page.keyboard.press("Tab");
    await expect(sidebar.getByRole("link", { name: "Помощь", exact: true })).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(grip).toBeFocused();
    expect(await gripMarkOpacity(grip)).toBe("1");
    await page.keyboard.press("Enter");
    await expect(grip).toHaveAttribute("aria-expanded", String(!expanded));
    await page.keyboard.press("Tab");
    await expect(grip).not.toBeFocused();
    await expect.poll(() => gripMarkOpacity(grip)).toBe("0");
  }
});

test.describe("wide touch navigation", () => {
  test.use({ hasTouch: true, isMobile: true });

  test("the grip stays visible without hover and can collapse and expand on touch", async ({ page }) => {
    test.skip(page.viewportSize()!.width < 1024, "The edge grip is available on wide layouts.");
    await page.goto("/app/keys");
    const grip = page.locator(".hosted-sidebar-grip");
    await expect(grip).toHaveAttribute("aria-expanded", "true");
    await expect.poll(() => gripMarkOpacity(grip)).toBe("1");
    await grip.tap();
    await expect(grip).toHaveAttribute("aria-expanded", "false");
    await expect.poll(() => gripMarkOpacity(grip)).toBe("1");
    await grip.tap();
    await expect(grip).toHaveAttribute("aria-expanded", "true");
  });
});

test("the sidebar follows the edge drag and snaps in both directions", async ({ page }) => {
  test.skip(page.viewportSize()!.width < 1024, "The edge grip is available on wide layouts.");
  await page.goto("/app/usage");
  const sidebar = page.locator(".relay-sidebar");
  const grip = sidebar.locator(".hosted-sidebar-grip");
  await expect(grip).toBeVisible();
  await expect(sidebar).toHaveCSS("width", "232px");

  let start = await startSidebarDrag(page);
  await page.mouse.move(start.x - 18, start.y, { steps: 4 });
  await expect(sidebar).toHaveCSS("width", "214px");
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "232px");

  start = await startSidebarDrag(page);
  await page.mouse.move(start.x - 64, start.y, { steps: 8 });
  await expect(sidebar).toHaveCSS("width", "168px");
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "232px");

  start = await startSidebarDrag(page);
  await page.mouse.move(start.x - 64, start.y, { steps: 8 });
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "56px");
  await expect(grip).toHaveAttribute("aria-expanded", "false");

  start = await startSidebarDrag(page);
  await page.mouse.move(start.x + 64, start.y, { steps: 8 });
  await expect(sidebar).toHaveCSS("width", "120px");
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "232px");
  await expect(grip).toHaveAttribute("aria-expanded", "true");
  await expect(page).toHaveURL(/\/app\/usage$/);
  await expect(page.getByRole("heading", { name: "Использование", exact: true })).toBeVisible();
});

test("narrow windows use the rail and phones use the drawer regardless of desktop preference", async ({ page }) => {
  test.skip(page.viewportSize()!.width < 1024, "Exercise the transition from a wide layout.");
  const wide = page.viewportSize()!;
  await page.goto("/app/models");
  const sidebar = page.locator(".relay-sidebar");
  const grip = sidebar.locator(".hosted-sidebar-grip");
  await expect(grip).toBeVisible();
  await grip.press("Enter");
  await expect(sidebar).toHaveCSS("width", "56px");
  await expect(grip).toBeFocused();
  await grip.press("Space");
  await expect(sidebar).toHaveCSS("width", "232px");

  const start = await startSidebarDrag(page);
  await page.mouse.move(start.x - 60, start.y);
  await expect(sidebar).toHaveCSS("width", "172px");
  await page.setViewportSize({ width: 1023, height: wide.height });
  await expect(grip).toHaveCount(0);
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "56px");
  await expect(sidebar.getByRole("button", { name: "Модели", exact: true })).toBeVisible();

  await page.setViewportSize({ width: 639, height: wide.height });
  await expect(sidebar).not.toBeVisible();
  await expect(page.getByRole("button", { name: "Меню", exact: true })).toBeVisible();
  await page.setViewportSize(wide);
  await expect(sidebar).toHaveCSS("width", "232px");
  await grip.click();
  await expect(sidebar).toHaveCSS("width", "56px");
  await page.setViewportSize({ width: 768, height: wide.height });
  await expect(grip).toHaveCount(0);
  await page.setViewportSize(wide);
  await expect(sidebar).toHaveCSS("width", "56px");
});

test("the phone drawer closes separately and restores focus to its menu button", async ({ page }) => {
  test.skip(page.viewportSize()!.width >= 640, "Phone navigation only.");
  await page.goto("/app/usage");
  const menu = page.getByRole("button", { name: "Меню", exact: true });
  const sidebar = page.getByRole("dialog", { name: "Навигация", exact: true });
  await menu.press("Enter");
  await expect(sidebar).toBeVisible();
  await expect(page.locator(".relay-content")).toHaveAttribute("inert", "");
  const logo = sidebar.getByRole("link", { name: "Relay Hosted, главная", exact: true });
  await expect(logo).toBeFocused();
  const close = sidebar.getByRole("button", { name: "Закрыть меню", exact: true });
  const logoBounds = (await logo.boundingBox())!, closeBounds = (await close.boundingBox())!;
  expect(logoBounds.x + logoBounds.width + 8).toBeLessThanOrEqual(closeBounds.x);
  await page.keyboard.press("Shift+Tab");
  await expect(sidebar.getByRole("link", { name: "Помощь", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toBeFocused();
  await menu.click();
  await close.click();
  await expect(sidebar).not.toBeVisible();
  await expect(menu).toBeFocused();
  await expect(page.locator(".relay-content")).not.toHaveAttribute("inert", "");
  await expect(page).toHaveURL(/\/app\/usage$/);
});

test("keys follow Overview and Help sits below Profile", async ({ page }, testInfo) => {
  await page.goto("/app/overview");
  const sidebar = page.locator(".relay-sidebar");
  const mobile = page.viewportSize()!.width < 640;
  if (mobile) await page.getByRole("button", { name: "Меню", exact: true }).click();
  const main = sidebar.locator(".sidebar-main-nav > .sidebar-nav-group:not(.sidebar-account-nav)");
  const account = sidebar.locator(".sidebar-account-nav");
  await expect(main.getByRole("button")).toHaveText(["Обзор", "API-ключи", "Использование", "Модели", "Статус"]);
  await expect(account.getByRole("button")).toHaveText(["Профиль"]);
  await expect(account.getByRole("link", { name: "Помощь", exact: true })).toHaveAttribute("href", "/docs");
  const mainBox = (await main.boundingBox())!;
  const accountBox = (await account.boundingBox())!;
  const sidebarBox = (await sidebar.boundingBox())!;
  expect(accountBox.y - mainBox.y - mainBox.height).toBeGreaterThan(32);
  expect(sidebarBox.y + sidebarBox.height - accountBox.y - accountBox.height).toBeLessThan(32);
  await sidebar.screenshot({ path: testInfo.outputPath("sidebar-bottom-account.png") });
  await main.getByRole("button", { name: "API-ключи", exact: true }).click();
  await expect(page).toHaveURL(/\/app\/keys$/);
  if (mobile) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await expect(main.getByRole("button", { name: "API-ключи", exact: true })).toHaveAttribute("aria-current", "page");
  await account.getByRole("button", { name: "Профиль", exact: true }).click();
  await expect(page).toHaveURL(/\/app\/profile$/);
  if (mobile) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await expect(account.getByRole("button", { name: "Профиль", exact: true })).toHaveAttribute("aria-current", "page");
  await expect(sidebar.getByRole("button", { name: "Выйти", exact: true })).toHaveCount(0);
});

test("owner profile sits at the bottom and sign-out requires confirmation from the profile", async ({ page }) => {
  await page.goto("/admin/notifications");
  const sidebar = page.locator(".relay-sidebar");
  const mobile = page.viewportSize()!.width < 640;
  const menu = page.getByRole("button", { name: "Меню", exact: true });
  if (mobile) await menu.click();
  else if (page.viewportSize()!.width >= 1024) await sidebar.getByRole("button", { name: "Свернуть меню", exact: true }).click();
  const profile = sidebar.locator(".sidebar-account-nav").getByRole("button", { name: "Профиль", exact: true });
  await expect(sidebar.getByRole("button", { name: "Выйти", exact: true })).toHaveCount(0);
  await expect(profile).toBeInViewport();
  await profile.click();
  await expect(page).toHaveURL(/\/admin\/profile$/);
  await expect(page.getByRole("heading", { name: "Профиль", exact: true })).toBeVisible();
  if (mobile) await menu.click();
  await expect(profile).toHaveAttribute("aria-current", "page");
  if (mobile) await page.keyboard.press("Escape");
  const logout = page.getByRole("main").getByRole("button", { name: "Выйти", exact: true });
  await expect(logout).toBeInViewport();
  await logout.click();
  const dialog = page.getByRole("dialog", { name: "Выйти из аккаунта?", exact: true });
  const cancel = dialog.getByRole("button", { name: "Отмена", exact: true });
  await expect(cancel).toBeFocused();
  const box = (await dialog.boundingBox())!;
  await page.mouse.click(box.x / 2, box.y + box.height / 2);
  await expect(dialog).toHaveCount(0);
  await expect(logout).toBeFocused();
  await expect(page).toHaveURL(/\/admin\/profile$/);
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await logout.click();
  await dialog.getByRole("button", { name: "Выйти", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.locator(".demo-signed-out")).toBeVisible();
});

test("removed help URLs render not found instead of the deleted page", async ({ page }) => {
  for (const url of ["/app/help", "/preview.html?page=help"]) {
    await page.goto(url);
    await expect(page.getByRole("heading", { name: "Страница не найдена", exact: true })).toBeVisible();
    await expect(page.locator(".help-layout, .help-guide")).toHaveCount(0);
  }
});
