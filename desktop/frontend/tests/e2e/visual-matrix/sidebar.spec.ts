import { expect, test, type Locator } from "../../support/bun-playwright";
import { checkSetupStep } from "@shared/test-fixtures/setupGuide";
import { installTauriMock } from "../tauri-mock";
import { locales, themes } from "./fixtures";

for (const reducedMotion of ["no-preference", "reduce"] as const) {
  test(`first setup welcomes once after startup and again from Help: ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion });
    await installTauriMock(page, { populated: false, mode: "local", locale: "en" });
    await page.addInitScript(() => {
      const arrivals: string[] = [];
      Object.assign(window, { arrivals });
      document.addEventListener("animationstart", event => {
        const row = event.target;
        if (!(row instanceof HTMLElement) || !row.matches(".setup-panel li") || event.animationName !== "setup-arrive") return;
        arrivals.push(document.getElementById("splash-screen") ? "covered" : getComputedStyle(row).animationDelay);
      });
    });
    const panel = page.locator(".setup-panel");
    const arrivals = async () => {
      await expect(page.locator("#splash-screen")).toHaveCount(0);
      await expect(panel).toBeVisible();
      return panel.evaluate(async node => {
        await Promise.allSettled(node.getAnimations({ subtree: true }).map(animation => animation.finished));
        return (window as Window & { arrivals: string[] }).arrivals;
      });
    };
    const expected = reducedMotion === "reduce" ? [] : ["0.05s", "0.1s", "0.15s"];
    await page.goto("/");
    expect(await arrivals()).toEqual(expected);
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await page.getByRole("button", { name: "Overview", exact: true }).click();
    expect(await arrivals()).toEqual(expected);
    await page.reload();
    expect(await arrivals()).toEqual([]);
    await panel.getByRole("button", { name: "Don’t show again" }).click();
    await expect(panel).toHaveCount(0);
    await page.getByRole("button", { name: "Help", exact: true }).click();
    await page.getByRole("button", { name: "Open guide", exact: true }).click();
    expect(await arrivals()).toEqual(expected);
    await expect(panel.locator("button.setup-step")).toBeFocused();
  });
}

for (const [locale, go] of [["en", "Go"], ["ru", "Перейти"], ["zh-CN", "前往"]] as const) {
  for (const platform of ["windows", "linux", "macos"] as const) {
    test(`first setup stays on three single lines in the sidebar: ${locale}, ${platform}`, async ({ page }) => {
      const compact = platform !== "windows";
      await page.setViewportSize(compact ? { width: 840, height: 560 } : { width: 1160, height: 760 });
      await installTauriMock(page, { platform, locale, theme: compact ? "light" : "dark", populated: false });
      await page.goto("/");
      const sidebar = page.locator(".relay-sidebar");
      if (compact) await sidebar.locator(".sidebar-grip").click();
      const guide = sidebar.locator(".setup-panel");
      const step = await checkSetupStep(guide, 1, expect);
      const hint = step.locator(".setup-hint");
      await expect(hint).toBeHidden();
      const bounds = (await guide.boundingBox())!;
      expect(bounds.height).toBeLessThanOrEqual(100);
      expect(bounds.y + bounds.height).toBeLessThanOrEqual((await sidebar.locator(".sidebar-bottom-actions").boundingBox())!.y);
      expect(await sidebar.locator(".sidebar-navigation").evaluate(nav => nav.scrollHeight <= nav.clientHeight)).toBe(true);
      await step.hover();
      await expect(hint).toBeVisible();
      await expect(hint).toContainText(go);
      expect(await hint.locator("span").evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      expect(await guide.boundingBox()).toEqual(bounds);
      await page.mouse.move(450, 2);
      await expect(hint).toBeHidden();
      await guide.locator("header .relay-icon-button").press("Tab");
      await expect(step).toBeFocused();
      await expect(hint).toBeVisible();
      expect(await guide.boundingBox()).toEqual(bounds);
    });
  }
}

for (const locale of locales) {
  for (const theme of themes) {
    for (const viewport of [{ width: 1240, height: 900 }, { width: 840, height: 560 }, { width: 1160, height: 420 }]) {
      test(`sidebar layout ${locale} ${theme} ${viewport.width}x${viewport.height}`, async ({ page }) => {
        await installTauriMock(page, { locale, theme, mode: "local", populated: true, gatewayRunning: true });
        await page.setViewportSize(viewport);
        await page.goto("/");
        const sidebar = page.locator(".relay-sidebar");
        const compact = viewport.width < 1024;
        const grip = sidebar.locator(".sidebar-grip");
        const mode = page.locator(".mode-picker-trigger");
        const help = sidebar.getByRole("button", { name: locale === "ru" ? "Помощь" : "Help", exact: true });
        const overview = sidebar.getByRole("button", { name: locale === "ru" ? "Обзор" : "Overview", exact: true });
        await expect(overview).toHaveAttribute("aria-current", "page");
        await expect(sidebar).toHaveCSS("width", compact ? "56px" : "204px");
        await expect(sidebar).not.toContainText(/API|v\d+\.\d+\.\d+/);
        await expect(sidebar.locator("button")).toHaveCount(10);
        await expect(grip).toHaveAttribute("aria-expanded", String(!compact));
        await expect(grip).toHaveAttribute("aria-controls", "desktop-sidebar");
        await expect(sidebar.locator(".sidebar-header button")).toHaveCount(1);
        if (compact) {
          expect((await sidebar.innerText()).trim()).toBe("");
          await expect(mode.locator("svg").last()).toBeHidden();
        } else {
          await expect(mode.locator(".mode-picker-label")).toBeVisible();
          expect(await mode.evaluate(button => {
            const bounds = button.getBoundingClientRect();
            const [icon, chevron] = [...button.querySelectorAll("svg")].map(svg => svg.getBoundingClientRect());
            return bounds.right - chevron.right === icon.left - bounds.left;
          })).toBe(true);
        }
        await expect(mode.locator("svg").first()).toBeVisible();
        await expect(mode).toHaveCSS("height", "40px");
        await expect(mode.locator(".mode-picker-label")).toHaveText(locale === "ru" ? "На устройстве" : "Computer");
        await mode.click();
        expect(await mode.locator("svg").first().evaluate((element) => getComputedStyle(element).transform)).toBe("none");
        const menu = page.getByRole("menu");
        await expect(menu.getByRole("menuitemradio")).toHaveCount(2);
        expect(await menu.evaluate((element) => {
          const rect = element.getBoundingClientRect();
          return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 36 && rect.bottom <= innerHeight;
        })).toBe(true);
        await page.keyboard.press("Escape");
        await expect(mode).toBeFocused();
        await page.keyboard.press("Tab");
        await expect(overview).toBeFocused();

        for (const button of await sidebar.locator("nav button").all()) {
          await button.scrollIntoViewIfNeeded();
          await expect(button).toBeInViewport({ ratio: 1 });
        }
        await help.scrollIntoViewIfNeeded();
        await expect(help).toBeInViewport({ ratio: 1 });
        await help.click();
        await expect(help).toHaveAttribute("aria-current", "page");
        await expect(sidebar.locator('[aria-current="page"]')).toHaveCount(1);
        await overview.scrollIntoViewIfNeeded();
        await overview.click();
        await expect(overview).toHaveAttribute("aria-current", "page");
        await expect(sidebar.locator('[aria-current="page"]')).toHaveCount(1);
        await expect(sidebar.locator(".sidebar-bottom-actions button")).toHaveCount(3);
        await expect(grip).toBeInViewport({ ratio: 1 });
        const geometry = await sidebar.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          const titlebar = document.querySelector(".titlebar")?.getBoundingClientRect();
          const actions = element.querySelector(".sidebar-bottom-actions")!.getBoundingClientRect();
          const grip = element.querySelector(".sidebar-grip")!.getBoundingClientRect();
          const header = element.querySelector(".sidebar-header")!.getBoundingClientRect();
          const toolbar = document.querySelector(".relay-page-header")!.getBoundingClientRect();
          return {
            top: bounds.top, bottom: bounds.bottom, titlebarBottom: titlebar?.bottom, height: innerHeight,
            edge: grip.top === bounds.top && grip.bottom === bounds.bottom && grip.left < bounds.right && grip.right >= bounds.right,
            headerAligned: header.top === bounds.top && header.height === 56 && header.bottom === toolbar.bottom,
            bottomActionsAnchored: actions.top > bounds.top + bounds.height / 2 && actions.bottom === bounds.bottom,
            clipped: [...element.querySelectorAll<HTMLElement>(".sidebar-navigation, .sidebar-bottom-actions, .sidebar-header, button:not(.sidebar-grip), button span")].filter((child) => {
              const rect = child.getBoundingClientRect();
              return child.scrollWidth > child.clientWidth + 1 || rect.left < bounds.left || rect.right > bounds.right;
            }).map((child) => child.className),
          };
        });
        expect(geometry.titlebarBottom).toBeDefined();
        expect(geometry.top).toBeGreaterThanOrEqual(geometry.titlebarBottom!);
        expect(geometry.bottom).toBeLessThanOrEqual(geometry.height);
        expect(geometry.edge).toBe(true);
        expect(geometry.headerAligned).toBe(true);
        expect(geometry.bottomActionsAnchored).toBe(true);
        expect(geometry.clipped).toEqual([]);
        await overview.blur();
        await page.mouse.move(500, 1);
        await page.screenshot({ path: `output/playwright/sidebar-${locale}-${theme}-${viewport.width}x${viewport.height}.png` });
        if (viewport.width === 1240) {
          await sidebar.screenshot({ path: `output/playwright/sidebar-panel-${locale}-${theme}.png` });
        }
      });
    }
  }
}

function edgeOpacity(grip: Locator) {
  return grip.evaluate(node => getComputedStyle(node, "::before").opacity);
}

test.describe("touch sidebar", () => {
  test.use({ hasTouch: true });

  test("sidebar edge stays hidden between taps without hover support", async ({ page }) => {
    await installTauriMock(page, { locale: "ru", theme: "light", mode: "local", populated: true });
    await page.goto("/");
    const grip = page.locator(".sidebar-grip");
    expect(await page.evaluate(() => matchMedia("(hover: none)").matches)).toBe(true);
    await expect(grip).toHaveAttribute("aria-expanded", "true");
    expect(await edgeOpacity(grip)).toBe("0");
    for (const expanded of ["false", "true"]) {
      await grip.tap();
      await expect(grip).toHaveAttribute("aria-expanded", expanded);
      await expect.poll(() => edgeOpacity(grip)).toBe("0");
    }
  });
});

test("sidebar edge follows the pointer, cancels cleanly and remembers only a completed drag", async ({ page }, info) => {
  await installTauriMock(page, { locale: "ru", theme: "dark", mode: "local", populated: true });
  await page.goto("/");
  const sidebar = page.locator(".relay-sidebar");
  const grip = sidebar.locator(".sidebar-grip");
  const mark = () => edgeOpacity(grip);
  const saved = () => page.evaluate(() => localStorage.getItem("relay.sidebarCollapsed"));
  const drag = async (dx: number, dy = 0) => {
    const { x, y, width, height } = (await sidebar.boundingBox())!;
    const edge = x + width - 4, middle = y + height / 2;
    await page.mouse.move(edge, middle);
    await page.mouse.down();
    const move = (xOffset: number) => page.mouse.move(edge + xOffset, middle + dy, { steps: 4 });
    await move(dx);
    return move;
  };
  await expect(sidebar).toHaveCSS("width", "204px");
  await expect(grip).toHaveCSS("cursor", "ew-resize");
  expect(await mark()).toBe("0");
  await page.screenshot({ path: info.outputPath("sidebar-rest.png") });
  await grip.hover();
  await expect.poll(mark).toBe("1");
  expect(await grip.evaluate(node => {
    const line = getComputedStyle(node, "::before");
    const hit = node.getBoundingClientRect();
    const panel = node.closest(".relay-sidebar")!.getBoundingClientRect();
    return {
      start: line.borderInlineStartWidth, end: line.borderInlineEndWidth,
      onEdge: hit.left + parseFloat(line.left) + parseFloat(line.width) === panel.right,
      fullHeight: parseFloat(line.height) === panel.height,
    };
  })).toEqual({ start: "0px", end: "1px", onEdge: true, fullHeight: true });
  await expect(sidebar).toHaveCSS("width", "204px");
  await page.screenshot({ path: info.outputPath("sidebar-edge.png") });
  await page.mouse.move(500, 1);
  expect(await mark()).toBe("0");

  await drag(-18);
  await expect(sidebar).toHaveCSS("width", "186px");
  expect(await mark()).toBe("1");
  await page.mouse.up();
  await drag(-40, 64);
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "204px");
  await drag(-64);
  await expect(sidebar).toHaveCSS("width", "140px");
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "204px");
  expect(await mark()).toBe("0");
  expect(await saved()).toBeNull();

  await drag(-170);
  await expect(sidebar).toHaveCSS("width", "56px");
  expect(await sidebar.evaluate(panel => {
    const edge = panel.getBoundingClientRect().right;
    const nav = panel.querySelector(".sidebar-navigation")!;
    return nav.scrollWidth <= nav.clientWidth && [...panel.querySelectorAll("svg")].every(icon => icon.getBoundingClientRect().right <= edge);
  })).toBe(true);
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "56px");
  expect(await mark()).toBe("0");
  expect(await saved()).toBe("true");
  await page.reload();
  await expect(sidebar).toHaveCSS("width", "56px");
  const expand = await drag(64);
  await expect(sidebar).toHaveCSS("width", "120px");
  await expand(170);
  await expect(sidebar).toHaveCSS("width", "204px");
  await page.mouse.up();
  await expect(sidebar).toHaveCSS("width", "204px");
  expect(await saved()).toBe("false");
  await page.mouse.move(500, 1);
  await sidebar.getByRole("button", { name: "Помощь", exact: true }).press("Tab");
  await expect(grip).toBeFocused();
  expect(await mark()).toBe("1");
  await grip.press("Enter");
  await expect(grip).toHaveAttribute("aria-expanded", "false");
  await expect(grip).toBeFocused();
  await page.emulateMedia({ forcedColors: "active" });
  expect(await mark()).toBe("1");
  expect(await grip.evaluate(node => getComputedStyle(node, "::before").borderInlineEndWidth)).toBe("2px");
  await grip.press("Space");
  await expect(grip).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("Tab");
  expect(await mark()).toBe("0");
});

test("compact sidebar labels appear on hover and keyboard focus without trapping Escape", async ({ page }) => {
  await page.setViewportSize({ width: 840, height: 560 });
  await installTauriMock(page, { locale: "ru", theme: "dark", mode: "local", populated: true });
  await page.goto("/");
  const sidebar = page.locator(".relay-sidebar");
  const tooltip = page.getByRole("tooltip");
  await sidebar.getByRole("button", { name: "Пул", exact: true }).hover();
  await expect(tooltip).toHaveText("Пул");
  await expect(tooltip).toHaveCSS("opacity", "1");
  await page.mouse.move(500, 1);
  const mode = sidebar.locator(".mode-picker-trigger");
  await mode.click();
  await page.keyboard.press("Tab");
  await expect(tooltip).toHaveText("На устройстве");
  await page.keyboard.press("Escape");
  await expect(sidebar.getByRole("menu")).toHaveCount(0);
  await expect(mode).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(tooltip).toHaveText("Обзор");
  await page.keyboard.press("Escape");
  await expect(tooltip).toHaveCount(0);
  await expect(sidebar.getByRole("button", { name: "Обзор", exact: true })).toBeFocused();
  await sidebar.getByRole("button", { name: "Развернуть боковую панель" }).click();
  const label = sidebar.getByRole("button", { name: "Подключения", exact: true }).locator("span");
  await label.hover();
  await expect(tooltip).toHaveCount(0);
  await page.mouse.move(500, 1);
  await label.evaluate(node => { node.style.maxWidth = "50px"; });
  await label.hover();
  await expect(tooltip).toHaveText("Подключения");
});

test("feedback does not move sidebar navigation or bottom actions", async ({ page }) => {
  await installTauriMock(page, { locale: "en", theme: "dark", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Access", exact: true }).click();
  const positions = () => page.locator(".sidebar-navigation button, .sidebar-bottom-actions button, .sidebar-header button").evaluateAll((buttons) => buttons.map((button) => {
    const { x, y } = button.getBoundingClientRect();
    return { x, y };
  }));
  const before = await positions();
  await page.locator(".gateway-api-controls").getByRole("button", { name: "Start API", exact: true }).click();
  await expect(page.locator(".global-feedback.success")).toBeVisible();
  expect(await positions()).toEqual(before);
  await page.locator(".global-feedback.success").hover();
  await page.locator(".global-feedback.success .relay-icon-button").click();
  await expect(page.locator(".global-feedback.success")).toHaveCount(0);
  expect(await positions()).toEqual(before);
});
