import { expect, test, type Page } from "../../support/bun-playwright";
import { checkMetricWheelDismissal } from "@shared/test-fixtures/usageSummary";
import { checkKeyboardHintScroll } from "@shared/test-fixtures/tooltip";
import { installTauriMock } from "../tauri-mock";

test("a wheel gesture dismisses metric hints even when no scrolling is needed", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  const metric = page.locator(".usage-overview .usage-success-metric");
  await expect(metric).toBeVisible();
  expect(await page.locator(".relay-content").evaluate(node => node.scrollHeight === node.clientHeight)).toBe(true);
  await checkMetricWheelDismissal(metric, expect);
});

async function openRules(page: Page, locale: "en" | "ru" = "en") {
  await installTauriMock(page, { mode: "local", locale, populated: true, mixedModels: true, modelReasoning: { "gpt-5.4": ["low", "high"] } });
  await page.goto("/");
  await page.getByRole("button", { name: locale === "ru" ? "Пул" : "Pool", exact: true }).click();
  await page.getByRole("tab", { name: locale === "ru" ? "Правила моделей" : "Model Rules" }).click();
}

test("tooltip pointers follow their triggers on all four sides", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.evaluate(() => {
    for (const [side, style] of Object.entries({ right: "left:8px;top:240px", left: "right:8px;top:240px", bottom: "left:400px;top:8px", top: "left:400px;bottom:8px" })) {
      const parent = document.createElement("div");
      if (side === "left" || side === "right") parent.className = "relay-sidebar";
      parent.style.cssText = `all:initial;position:fixed;z-index:999;width:32px;height:32px;${style}`;
      const button = document.createElement("button");
      button.id = `arrow-${side}`;
      button.textContent = side;
      button.style.cssText = "width:32px;height:32px";
      button.setAttribute("data-relay-tooltip", "Synthetic pointer explanation");
      parent.append(button);
      document.body.append(parent);
    }
  });
  for (const side of ["right", "left", "bottom", "top"]) {
    const anchor = page.locator(`#arrow-${side}`);
    await anchor.hover();
    const hint = page.getByRole("tooltip", { name: "Synthetic pointer explanation", exact: true });
    await expect(hint).toHaveAttribute("data-placement", side);
    await expect(hint).toHaveCSS("opacity", "1");
    const pointer = await hint.evaluate(element => {
      const style = getComputedStyle(element, "::before");
      return { width: style.width, height: style.height, after: getComputedStyle(element, "::after").content };
    });
    expect(pointer).toEqual({ width: "8px", height: "8px", after: "none" });
    const rect = await hint.boundingBox();
    expect(rect!.x).toBeGreaterThanOrEqual(8);
    expect(rect!.y).toBeGreaterThanOrEqual(8);
    expect(rect!.x + rect!.width).toBeLessThanOrEqual(page.viewportSize()!.width - 8);
    expect(rect!.y + rect!.height).toBeLessThanOrEqual(page.viewportSize()!.height - 8);
  }
});

test("model hints use one themed overlay and dismiss on Escape, click and navigation", async ({ page }) => {
  await openRules(page, "ru");
  const drag = page.locator(".model-rule-drag-handle").first();
  const hint = await drag.getAttribute("data-relay-tooltip");
  await drag.hover();
  await expect(page.getByRole("tooltip")).toHaveText(hint!);
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await expect(drag).toHaveAttribute("aria-describedby", await page.getByRole("tooltip").getAttribute("id") as string);
  await page.screenshot({ path: "output/playwright/tooltips-rules-ru.png" });
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await expect(drag).not.toHaveAttribute("aria-describedby");

  const toggle = page.locator(".model-toggle").first();
  await toggle.hover();
  await expect(page.getByRole("tooltip")).toHaveCount(1);
  await drag.hover();
  await expect(page.getByRole("tooltip")).toHaveText(hint!);
  await drag.click();
  await expect(page.getByRole("tooltip")).toHaveCount(0);

  await page.keyboard.press("Tab");
  await drag.focus();
  await expect(page.getByRole("tooltip")).toHaveText(hint!);
  await expect(page.getByRole("tooltip")).toHaveAttribute("data-instant", "true");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await expect(page.locator("[title]")).toHaveCount(0);
});

test("visible identifiers have no redundant hint but clipped identifiers retain the full value", async ({ page }) => {
  await openRules(page);
  const model = page.locator(".model-rule-identity strong").first();
  await model.hover();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await model.evaluate(node => { node.style.maxWidth = "20px"; });
  await page.mouse.move(0, 0);
  await model.hover();
  await expect(page.getByRole("tooltip")).toHaveText(await model.innerText());
  await page.mouse.move(0, 0);
  await page.locator('[data-model-reasoning-edit="gpt-5.4"]').click();
  const name = page.locator(".model-reasoning-model");
  await name.hover();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await page.mouse.move(0, 0);
  await name.evaluate((node) => { node.style.width = "20px"; node.style.display = "block"; });
  await name.hover();
  await expect(page.getByRole("tooltip")).toHaveText(await name.innerText());
  await page.evaluate(() => window.dispatchEvent(new Event("resize")));
  await expect(page.getByRole("tooltip")).toHaveCount(0);
});

test("keyboard hints survive focus scrolling and dismiss when scrolled out of view", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await checkKeyboardHintScroll(page.locator("body"), expect);
});

test("source editor does not expose obsolete route controls or tooltips", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true,
    sourceProtocolBindings: [{ wireApi: "responses", adapter: "native", modelIds: ["gpt-5.4"] }] });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources" }).click();
  const source = page.locator(".source-card").filter({ hasText: "Example compatible API" });
  await source.locator(".account-row-menu summary").click();
  await source.getByRole("menuitem", { name: "Edit", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await expect(dialog.locator(".source-add-adapters")).toHaveCount(0);
  await expect(dialog.locator(".source-route-cell")).toHaveCount(0);
  await expect(page.locator("[title]")).toHaveCount(0);
});

test("delegated hints preserve descriptions and reposition identical text on different anchors", async ({ page }) => {
  await openRules(page);
  // Exercise shared DOM behavior with synthetic values, without provider/account data.
  await page.evaluate(() => {
    const fixture = document.createElement("div");
    fixture.id = "tooltip-fixture";
    fixture.style.cssText = "position:fixed;bottom:10px;left:10px;right:10px;z-index:999;display:flex;justify-content:space-between";
    for (const id of ["first", "second"]) {
      const button = document.createElement("button");
      button.id = `tooltip-${id}`;
      button.textContent = id;
      button.setAttribute("data-relay-tooltip", "Synthetic explanation with the same text");
      button.setAttribute("aria-describedby", "existing-description");
      fixture.append(button);
    }
    document.body.append(fixture);
  });
  const first = page.locator("#tooltip-first");
  const second = page.locator("#tooltip-second");
  await first.hover();
  await expect(page.getByRole("tooltip")).toHaveAttribute("data-positioned", "true");
  const before = await page.getByRole("tooltip").boundingBox();
  await second.hover();
  await expect(first).toHaveAttribute("aria-describedby", "existing-description");
  await expect(second).toHaveAttribute("aria-describedby", /^existing-description .+/);
  await expect(page.getByRole("tooltip")).toHaveAttribute("data-placement", "top");
  await expect.poll(async () => (await page.getByRole("tooltip").boundingBox())!.x).toBeGreaterThan(before!.x);
  const after = await page.getByRole("tooltip").boundingBox();
  expect(after!.x + after!.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  await second.evaluate((node) => node.setAttribute("data-relay-tooltip", "Updated explanation"));
  await expect(page.getByRole("tooltip")).toHaveText("Updated explanation");
  await second.evaluate((node) => node.remove());
  await expect(page.getByRole("tooltip")).toHaveCount(0);
});

test("disabled Relay buttons expose their reason on keyboard focus", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, gatewayRunning: false, theme: "dark" });
  await page.goto("/");
  await page.getByRole("button", { name: "Access", exact: true }).click();
  const anchor = page.locator(".relay-disabled-tooltip-anchor").filter({ has: page.locator(".oauth-binding-switch") });
  await anchor.hover();
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveText("Start pool");
  await expect(hint).toHaveCSS("opacity", "1");
  await page.screenshot({ path: "output/playwright/tooltips-disabled-dark.png" });
  await page.keyboard.press("Escape");
  await page.keyboard.press("Tab");
  await anchor.focus();
  await expect(hint).toHaveAttribute("data-instant", "true");
  await page.keyboard.press("Escape");
  await expect(hint).toHaveCount(0);
});

test("a nested custom control wins over a delegated parent hint", async ({ page }) => {
  await openRules(page);
  const row = page.locator(".model-rules tr[data-model-id]").first();
  await row.evaluate((node) => node.setAttribute("data-relay-tooltip", "Synthetic row explanation"));
  const toggle = row.locator(".model-toggle");
  await toggle.hover();
  await expect(page.getByRole("tooltip")).toHaveText(await toggle.getAttribute("aria-label") as string);
  await row.locator('[data-column="actions"]').hover();
  await expect(page.getByRole("tooltip")).toHaveText("Synthetic row explanation");
  await toggle.hover();
  await expect(page.getByRole("tooltip")).toHaveText(await toggle.getAttribute("aria-label") as string);
  await row.evaluate((node) => node.removeAttribute("data-relay-tooltip"));
});

test("main pages and model rules contain no browser tooltip attributes", async ({ page }) => {
  await openRules(page);
  await expect(page.locator("[title]")).toHaveCount(0);
  for (const name of ["Overview", "Connections", "Pool", "Access", "Usage", "Settings"]) {
    await page.getByRole("button", { name, exact: true }).click();
    await expect(page.locator("[title]")).toHaveCount(0);
  }
});

test("shared navigation distinguishes visible keyboard focus from pointer focus", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, theme: "dark" });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);

  const usage = page.getByRole("button", { name: "Usage", exact: true });
  await page.keyboard.press("Tab");
  await usage.focus();
  await expect(usage).toBeFocused();
  const focusStyle = await usage.evaluate((element) => {
    const style = getComputedStyle(element);
    return { outlineStyle: style.outlineStyle, outlineWidth: style.outlineWidth, boxShadow: style.boxShadow };
  });
  expect(focusStyle.outlineStyle).toBe("solid");
  expect(focusStyle.outlineWidth).toBe("2px");
  expect(focusStyle.boxShadow).toBe("none");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await usage.click();
  await expect(usage).toHaveCSS("outline-style", "none");
});
