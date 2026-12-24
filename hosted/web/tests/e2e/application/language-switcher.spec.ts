import { expect, test } from "@playwright/test";
import type { Locator, Page } from "@playwright/test";
import { locales } from "@/i18n/registry";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

const picker = (page: Page) => page.locator(".language-switcher").getByRole("combobox");
const menu = (page: Page) => page.getByRole("listbox").and(page.locator(".language-menu"));

async function expectBelow(control: Locator, list: Locator) {
  await expect(list).toBeVisible();
  await expect(list).toHaveAttribute("aria-orientation", "vertical");
  const anchor = (await control.boundingBox())!;
  expect((await list.boundingBox())!.y).toBeGreaterThan(anchor.y + anchor.height);
  expect(await list.evaluate(element => {
    const box = element.getBoundingClientRect();
    return box.left >= 0 && box.right <= innerWidth && box.bottom <= innerHeight;
  })).toBe(true);
}

async function chooseLanguage(page: Page, code: string, label: string) {
  await picker(page).click();
  await menu(page).getByRole("option", { name: label, exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", code);
  await expect(menu(page)).toHaveCount(0);
  await expect(picker(page)).toBeFocused();
}

// Extend the language registry in this browser only; no extra production locales.
async function addTestLanguages(page: Page) {
  await page.route("**/src/i18n/registry.ts*", async route => {
    const response = await route.fetch();
    const extension = `locales.push(...${JSON.stringify([
      ["de", "Deutsch"], ["es", "Español"], ["fr", "Français"], ["ja", "日本語"],
    ])}.map(([code, label]) => ({ ...locales.find(entry => entry.code === "en"), code, label })));`;
    const body = (await response.text()).replace("export function languageCode", `${extension}\nexport function languageCode`);
    await route.fulfill({ response, body });
  });
}

test("language codes fit the public header and the selected locale survives reload", async ({ page }) => {
  await page.goto("/");
  const control = picker(page);
  const theme = page.locator(".landing-header [data-theme-toggle]");
  const signIn = page.locator(".landing-header .landing-dashboard");
  const brand = page.locator(".landing-header .landing-brand");
  expect(await control.evaluate(element => element.tagName)).toBe("BUTTON");
  await expect(control).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(control.locator("svg, .language-flag")).toHaveCount(0);
  for (const { code, label } of locales) {
    await chooseLanguage(page, code, label);
    await expect(control).toHaveText(code.split("-")[0]!.toUpperCase());
    await expect(control).toHaveAccessibleName(new RegExp(`: ${label}$`));
    const anchor = (await control.boundingBox())!;
    const text = (await control.locator(".option-value").boundingBox())!;
    const themeBox = (await theme.boundingBox())!;
    expect([anchor.width, anchor.height, anchor.y]).toEqual([themeBox.width, themeBox.height, themeBox.y]);
    expect(Math.abs(text.x + text.width / 2 - anchor.x - anchor.width / 2)).toBeLessThanOrEqual(1);
    expect(Math.abs(text.y + text.height / 2 - anchor.y - anchor.height / 2)).toBeLessThanOrEqual(1);
    expect((await signIn.boundingBox())!.x).toBeGreaterThan(themeBox.x);
    expect(anchor.x).toBeGreaterThan((await brand.boundingBox())!.x);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", code);
  }
});

test("the same downward list leaves the landing, entry and workspace headers in place", async ({ page }, testInfo) => {
  for (const path of ["/", "/docs", "/login", "/app/overview", "/admin/connections", "/app/keys"]) {
    await page.goto(path);
    if (path === "/login" && page.viewportSize()!.width <= 700) {
      await expect(page.getByRole("heading", { name: "Вход", exact: true })).toBeVisible();
      await expect(picker(page)).toHaveCount(0);
      continue;
    }
    const control = picker(page);
    await expect(control).toHaveText("RU");
    await page.evaluate(() => document.fonts.ready);
    const neighbours = page.locator(".landing-header, .hosted-tools, .landing-brand, .landing-dashboard, [data-theme-toggle], .notification-button, .hosted-balance, .owner-section-controls .relay-page-actions").filter({ visible: true });
    const geometry = () => neighbours.evaluateAll(elements => elements.map(element => element.getBoundingClientRect().toJSON()));
    const before = await geometry();
    const anchor = await control.boundingBox();
    await control.click();
    const list = menu(page);
    await expectBelow(control, list);
    await expect(list.getByRole("option")).toHaveText(locales.map(locale => locale.label));
    await expect(list.getByRole("option", { selected: true })).toHaveAccessibleName("Русский");
    expect(await list.evaluate(element => element.clientHeight === element.scrollHeight)).toBe(true);
    expect(await geometry()).toEqual(before);
    expect(await control.boundingBox()).toEqual(anchor);
    if (path === "/admin/connections") {
      const signIn = page.getByRole("button", { name: "Войти", exact: true });
      expect(await signIn.evaluate(element => {
        const box = element.getBoundingClientRect();
        return element.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
      })).toBe(true);
      await page.screenshot({ path: testInfo.outputPath("connections-language.png"), animations: "disabled" });
    }
    await control.click();
    await expect(list).toHaveCount(0);
  }
});

test("keyboard previews do not change the saved language until confirmed", async ({ page }) => {
  await page.goto("/");
  const control = picker(page);
  const list = menu(page);
  const brand = page.locator(".landing-header .landing-brand");
  const theme = page.locator(".landing-header [data-theme-toggle]");
  const active = list.locator('[data-active="true"]');
  await brand.focus();
  await page.keyboard.press("Tab");
  await expect(control).toBeFocused();
  await expect(control).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await page.keyboard.press("Space");
  await expect(control).toBeFocused();
  await expect(control).toHaveAttribute("aria-controls", (await list.getAttribute("id"))!);
  await page.keyboard.press("ArrowDown");
  await expect(active).toHaveText("English");
  await expect(control).toHaveAttribute("aria-activedescendant", (await active.getAttribute("id"))!);
  await expect(list.getByRole("option", { selected: true })).toHaveText("Русский");
  await page.keyboard.press("End");
  await expect(active).toHaveText("简体中文");
  await page.keyboard.press("Escape");
  await expect(control).toHaveText("RU");
  await expect(control).toBeFocused();
  await expect(list).toHaveCount(0);
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("e");
  await expect(active).toHaveText("English");
  await page.keyboard.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await page.keyboard.press("Home");
  await expect(active).toHaveText("Русский");
  await page.keyboard.press("Tab");
  await expect(theme).toBeFocused();
  await expect(list).toHaveCount(0);
  await control.press("Enter");
  await page.keyboard.press("Shift+Tab");
  await expect(brand).toBeFocused();
  await expect(list).toHaveCount(0);
  await expect(control).toHaveText("EN");
  await control.click();
  await page.locator(".landing-hero").click({ position: { x: 20, y: 20 } });
  await expect(list).toHaveCount(0);
});

test("the cabinet bell and theme stay reachable while the language menu is open", async ({ page }) => {
  await page.goto("/app/keys");
  const bell = page.locator(".notification-button");
  const theme = page.locator(".hosted-tools [data-theme-toggle]");
  const unread = await bell.getAttribute("data-unread");
  await bell.click();
  await expect(page.locator("#notifications-panel")).toBeVisible();
  await picker(page).click();
  await expect(menu(page)).toBeVisible();
  await expect(page.locator("#notifications-panel")).toHaveCount(0);
  await expect(bell).toBeVisible();
  await expect(theme).toBeVisible();
  await page.keyboard.press("Tab");
  await expect(theme).toBeFocused();
  await expect(menu(page)).toHaveCount(0);
  await picker(page).press("Space");
  await page.keyboard.press("Shift+Tab");
  await expect(bell).toBeFocused();
  await expect(bell).toHaveAttribute("data-unread", unread!);
  await picker(page).click();
  await bell.click();
  await expect(menu(page)).toHaveCount(0);
  await expect(page.locator("#notifications-panel")).toBeVisible();
});

test("the connections action stays clear even when it wraps below the language button", async ({ page }) => {
  await page.setViewportSize({ width: 590, height: 740 });
  await page.goto("/admin/connections");
  const control = picker(page);
  const signIn = page.getByRole("button", { name: "Войти", exact: true });
  await expect(signIn).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  const before = (await signIn.boundingBox())!;
  await control.click();
  const list = menu(page);
  await expectBelow(control, list);
  const clip = (await list.boundingBox())!;
  expect(clip.x).toBeLessThan(before.x + before.width);
  expect(clip.x + clip.width).toBeGreaterThan(before.x);
  expect(clip.y + clip.height).toBeLessThanOrEqual(before.y);
  expect(await signIn.boundingBox()).toEqual(before);
  const last = list.getByRole("option", { name: "简体中文" });
  await page.keyboard.press("End");
  await expect(last).toBeInViewport({ ratio: 1 });
  await page.setViewportSize({ width: 590, height: 760 });
  await expect(last).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Home");
  await list.hover();
  await page.mouse.wheel(0, 180);
  await expect(last).toBeInViewport({ ratio: 1 });
  await signIn.click();
  await expect(list).toHaveCount(0);
  await expect(page.getByRole("dialog")).toBeVisible();

  await page.goto("/admin/connections");
  await chooseLanguage(page, "zh-CN", "简体中文");
  const compactSignIn = page.getByRole("button", { name: "登录", exact: true });
  await expect(compactSignIn).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  const action = (await compactSignIn.boundingBox())!;
  await control.click();
  await expectBelow(control, list);
  expect((await list.boundingBox())!.y).toBeGreaterThanOrEqual(action.y + action.height);
  await expect(list.getByRole("option", { name: "Русский", exact: true })).toBeInViewport({ ratio: 1 });
  expect(await compactSignIn.boundingBox()).toEqual(action);
});

test("five rows fit before scrolling; wheel and keyboard reveal the rest without moving the landing", async ({ page }) => {
  await addTestLanguages(page);
  await page.goto("/");
  const control = picker(page);
  const list = menu(page);
  const options = list.getByRole("option");
  await control.click();
  await expect(options).toHaveCount(7);
  for (const viewport of [{ width: 1440, height: 840 }, { width: 320, height: 740 }, { width: 768, height: 185 }]) {
    await page.setViewportSize(viewport);
    await expectBelow(control, list);
    expect(await list.evaluate(element => {
      const row = element.firstElementChild!.getBoundingClientRect().height;
      const padding = parseFloat(getComputedStyle(element).paddingBlockStart) + parseFloat(getComputedStyle(element).paddingBlockEnd);
      return element.clientHeight <= 5 * row + padding && element.scrollHeight > element.clientHeight;
    })).toBe(true);
    if (viewport.height > 300) await expect(options.nth(4)).toBeInViewport({ ratio: 1 });
    await expect(options.nth(5)).not.toBeInViewport({ ratio: 1 });
  }
  await page.setViewportSize({ width: 390, height: 740 });
  const scrollBefore = await page.evaluate(() => scrollY);
  await list.hover();
  await page.mouse.wheel(0, 280);
  await expect(options.last()).toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => scrollY)).toBe(scrollBefore);
  expect(await list.evaluate(element => !element.dispatchEvent(new WheelEvent("wheel", {
    deltaY: 120, ctrlKey: true, cancelable: true, bubbles: true,
  })))).toBe(false);
  await page.keyboard.press("Home");
  await expect(options.first()).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("End");
  await expect(options.last()).toBeInViewport({ ratio: 1 });
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
  await page.keyboard.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("lang", "ja");
  await expect(list).toHaveCount(0);
});

test("touch users can swipe to a sixth language and tap to select it", async ({ browser }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Dedicated touch viewport.");
  const context = await browser.newContext({ viewport: { width: 320, height: 740 }, hasTouch: true,
    baseURL: testInfo.project.use.baseURL!, storageState: testInfo.project.use.storageState! });
  try {
    const page = await context.newPage();
    await workspace(page);
    await addTestLanguages(page);
    await page.goto("/");
    await picker(page).tap();
    const list = menu(page);
    await expect(list.getByRole("option").first()).toHaveCSS("height", "44px");
    const box = (await list.boundingBox())!;
    const session = await context.newCDPSession(page);
    const x = box.x + box.width / 2;
    const y = box.y + box.height - 24;
    const pageScroll = await page.evaluate(() => scrollY);
    await session.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
    for (const dy of [24, 58, 96, 140, 185]) {
      await session.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y: y - dy }] });
    }
    // Lift a stationary finger; a fling consumes the next tap in Chromium.
    await page.waitForTimeout(160);
    await session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await expect.poll(() => list.evaluate(element => element.scrollHeight - element.clientHeight - element.scrollTop)).toBeLessThanOrEqual(1);
    const choice = list.getByRole("option", { name: "Français" });
    await expect(choice).toBeInViewport({ ratio: 1 });
    expect(await page.evaluate(() => scrollY)).toBe(pageScroll);
    await choice.tap();
    await expect(page.locator("html")).toHaveAttribute("lang", "fr");
    await expect(list).toHaveCount(0);
    await session.detach();
  } finally { await context.close(); }
});

test("the entry header retains its alignment and the menu works without browser storage", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, "localStorage", { get() { throw new DOMException("Denied", "SecurityError"); } });
  });
  await page.goto("/");
  const landing = await page.locator(".landing-header").boundingBox();
  await chooseLanguage(page, "ru", "Русский");
  await page.goto("/login");
  await expect(page.getByRole("region", { name: "Sign in", exact: true })).toBeVisible();
  await expect(page.locator(".relay-shell")).toHaveCount(0);
  if (page.viewportSize()!.width <= 700) {
    await expect(page.getByRole("banner")).toHaveCount(0);
    await page.getByRole("link", { name: "Back", exact: true }).click();
  }
  await expect(page.getByRole("banner")).toBeVisible();
  expect(await page.getByRole("banner").boundingBox()).toEqual(landing);
  await chooseLanguage(page, "zh-CN", "简体中文");
  await chooseLanguage(page, "en", "English");
});

test("keyboard indicators remain visible in high contrast without motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce", forcedColors: "active" });
  await page.goto("/");
  const control = picker(page);
  await control.press("Space");
  await expect(control).toHaveCSS("transition-duration", "0s");
  await expect(control).toHaveCSS("outline-width", "1px");
  await page.keyboard.press("End");
  await expect(menu(page).locator('[data-active="true"]')).toHaveCSS("outline-style", "solid");
  await expect(menu(page).getByRole("option", { selected: true })).toHaveCSS("forced-color-adjust", "none");
  await page.keyboard.press("Escape");
  await expect(control).toBeFocused();
  await expect(menu(page)).toHaveCount(0);
});
