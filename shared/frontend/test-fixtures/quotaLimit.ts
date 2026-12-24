import type { Locator, expect as playwrightExpect } from "@playwright/test";

/** Both sliders store basis points but move in percentage points. */
export async function checkQuotaKeyboard(slider: Locator, saved: string, labels: {
  atZero: RegExp; onePercent: RegExp;
}, expect: typeof playwrightExpect) {
  await expect(slider).toHaveValue(saved);
  await slider.press("Home");
  await expect(slider).toHaveValue("0");
  await expect(slider).toHaveAttribute("aria-valuetext", labels.atZero);
  await expect(slider).not.toHaveAttribute("aria-disabled", "true");
  await slider.press("ArrowRight");
  await expect(slider).toHaveValue("100");
  await expect(slider).toHaveAttribute("aria-valuetext", labels.onePercent);
  await expect(slider).not.toHaveAttribute("aria-disabled", "true");
}

export async function checkPassiveWheel(slider: Locator, expect: typeof playwrightExpect) {
  const before = await slider.inputValue();
  await slider.hover();
  await expect(slider).toHaveCSS("cursor", "ew-resize");
  await expect(slider).not.toBeFocused();
  expect(await slider.evaluate(input => input.dispatchEvent(new WheelEvent("wheel", {
    bubbles: true, cancelable: true, deltaY: 120,
  })))).toBe(true);
  await expect(slider).toHaveValue(before);
}

export async function dragQuotaToMaximum(slider: Locator, atMaximum: RegExp, expect: typeof playwrightExpect) {
  const mouse = slider.page().mouse;
  const box = (await slider.boundingBox())!;
  const y = box.y + box.height / 2;
  await mouse.move(box.x + 3, y);
  await expect(slider).toHaveCSS("cursor", "ew-resize");
  await mouse.down();
  await mouse.move(box.x + box.width - 2, y, { steps: 10 });
  await mouse.up();
  await expect(slider).toHaveValue("10000");
  await expect(slider).toHaveAttribute("aria-valuetext", atMaximum);
}
