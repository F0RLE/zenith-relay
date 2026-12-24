import { expect, test } from "@playwright/test";
import { phoneFilters, showExtraFilters } from "../support/usage-filters";
import { keyName } from "../support/usage";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

test("model menu uses launcher pine and cream, no native popup or mouse focus ring, and fits the viewport", async ({ page }, testInfo) => {
  await page.goto("/app/overview");
  await expect(page.locator(".relay-page select")).toHaveCount(0);
  const trigger = page.getByRole("combobox", { name: "Модель статистики", exact: true });
  await expect(trigger).toHaveCSS("box-shadow", "none");
  const restingShadow = await trigger.evaluate(element => getComputedStyle(element).boxShadow);
  const restingBorder = await trigger.evaluate(element => getComputedStyle(element).borderTopColor);
  await trigger.hover();
  await expect(trigger).toHaveCSS("border-top-color", restingBorder);
  await trigger.click();
  await expect(trigger).toHaveAttribute("aria-expanded", "true");
  expect(await trigger.evaluate(element => {
    const style = getComputedStyle(element);
    return { outline: style.outlineStyle, shadow: style.boxShadow };
  })).toEqual({ outline: "none", shadow: restingShadow });
  const list = page.getByRole("listbox", { name: "Модель статистики", exact: true });
  const selected = list.getByRole("option", { name: "Все модели", exact: true });
  await expect(selected).toHaveAttribute("aria-selected", "true");
  const pine = await page.locator(".relay-sidebar").evaluate(element => getComputedStyle(element).backgroundColor);
  await expect(list).toHaveCSS("background-color", pine);
  await expect(list).not.toHaveCSS("box-shadow", "none");
  await expect(trigger).toHaveCSS("background-color", pine);
  await expect(list).toHaveCSS("border-top-width", "0px");
  await expect(selected).toHaveCSS("background-color", "rgb(240, 242, 220)");
  await expect(selected).toHaveCSS("color", "rgb(22, 76, 60)");
  await expect(list).toHaveCSS("border-radius", "12px");
  if (page.viewportSize()!.width <= 639) {
    expect(await selected.evaluate(element => element.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
  }
  expect(await list.evaluate(element => {
    const rect = element.getBoundingClientRect();
    return rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight
      && element.scrollWidth <= element.clientWidth
      && getComputedStyle(element).colorScheme === getComputedStyle(document.querySelector(".relay-app")!).colorScheme;
  })).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("model-menu.png") });
  await list.getByRole("option", { name: "fixture-model", exact: true }).click();
  await expect(list).toHaveCount(0);
  await expect(trigger).toHaveText("fixture-model");
  await expect(trigger).toBeFocused();
  await trigger.click();
  await expect(list.getByRole("option", { name: "fixture-model", exact: true })).toHaveAttribute("aria-selected", "true");
  await page.getByRole("button", { name: "24 часа", pressed: true, exact: true }).click();
  await expect(list).toHaveCount(0);
});

test("usage period never gains a ring when switching from keyboard to pointer", async ({ page }) => {
  await page.goto("/app/usage");
  const trigger = page.getByRole("combobox", { name: "Период, UTC", exact: true });
  const border = await trigger.evaluate(element => getComputedStyle(element).borderTopColor);
  await trigger.hover();
  await expect(trigger).toHaveCSS("border-top-color", border);
  await trigger.focus();
  await trigger.press("ArrowDown");
  await expect(trigger).toHaveCSS("outline-style", "none");
  await trigger.press("Escape");
  await expect(trigger).toHaveCSS("border-top-color", border);
  await trigger.click();
  await expect(trigger).toHaveCSS("outline-style", "none");
  await page.getByRole("option", { name: "Последние 7 дней", exact: true }).hover();
  await expect(page.getByRole("option", { name: "Последние 7 дней", exact: true })).toHaveCSS("outline-style", "none");
  await page.getByRole("option", { name: "Последние 7 дней", exact: true }).click();
  await expect(trigger).toHaveText("7 дней");
  await expect(trigger).toHaveCSS("outline-style", "none");
  await expect(trigger).toHaveCSS("box-shadow", "none");
  await expect(trigger).toHaveCSS("border-top-color", border);
});

test("usage menu switching works with desktop pointer and mobile keyboard", async ({ page }) => {
  await page.goto("/app/usage");
  if (phoneFilters(page)) await showExtraFilters(page);
  const model = page.getByRole("combobox", { name: "Модель", exact: true });
  const key = page.getByRole("combobox", { name: "API-ключ", exact: true });
  await expect(model).toHaveJSProperty("tagName", "BUTTON");
  await expect(key).toHaveJSProperty("tagName", "BUTTON");
  await model.click();
  await expect(page.getByRole("listbox", { name: "Модель", exact: true })).toBeVisible();
  if (phoneFilters(page)) {
    // The mobile fields stack: the open model list covers the key trigger.
    // Tab switches controls through the public keyboard path, without forced clicks.
    await page.keyboard.press("Tab");
    await expect(key).toBeFocused();
    await page.keyboard.press("Enter");
  } else await key.click();
  await expect(model).toHaveAttribute("aria-expanded", "false");
  await expect(key).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByRole("listbox")).toHaveCount(1);
  await expect(page.getByRole("listbox", { name: "API-ключ", exact: true })).toBeVisible();
  await page.getByRole("option", { name: keyName, exact: true }).click();
  await expect(page.locator('.request-table tbody td[data-column="key"]')).toHaveText([keyName]);
});

test("workspace filters share launcher styling and honor reduced motion and high contrast", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/app/overview");
  const trigger = page.getByRole("combobox", { name: "Модель статистики", exact: true });
  await trigger.click();
  const list = page.getByRole("listbox");
  const selected = list.locator('[aria-selected="true"]');
  await expect(selected).toHaveCSS("background-color", "rgb(240, 242, 220)");
  await expect(list).toHaveCSS("animation-name", "none");
  await expect(trigger).toHaveCSS("transition-duration", "0s");
  await trigger.press("Escape");
  await page.emulateMedia({ forcedColors: "active" });
  await trigger.focus();
  await trigger.press("ArrowDown");
  await expect(list).toHaveCSS("border-top-width", "1px");
  await expect(list).toHaveCSS("box-shadow", "none");
  await expect(selected).toHaveCSS("forced-color-adjust", "none");
  await trigger.press("Escape");
  await expect(trigger).toBeFocused();
});
