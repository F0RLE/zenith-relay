import type { Page, expect as playwrightExpect } from "@playwright/test";

/** Detect controlled-field writes and replaced nodes, not machine-dependent frame times. */
export async function changedPoolFields(page: Page, selector: string, during: () => Promise<void>) {
  const observer = await page.evaluateHandle(selector => {
    const inputs = [...document.querySelectorAll<HTMLInputElement>(selector)];
    if (!inputs.length) throw new Error(`No fields matching ${selector}`);
    const changes = new Set<number>();
    const restore = inputs.map((input, index) => {
      const own = Object.getOwnPropertyDescriptor(input, "checked");
      const field = own ?? Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "checked")!;
      Object.defineProperty(input, "checked", {
        ...field, set(value: boolean) { changes.add(index); field.set!.call(input, value); },
      });
      return () => own ? Object.defineProperty(input, "checked", own) : Reflect.deleteProperty(input, "checked");
    });
    return () => {
      restore.forEach(reset => reset());
      inputs.forEach((input, index) => { if (!input.isConnected) changes.add(index); });
      return [...changes];
    };
  }, selector);
  let changed: number[];
  try {
    await during();
    await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  } finally {
    changed = await observer.evaluate(stop => stop());
    await observer.dispose();
  }
  return changed;
}

export async function checkIsolatedSelection(page: Page, selector: string, expect: typeof playwrightExpect) {
  const inputs = page.locator(selector);
  await expect(inputs.nth(1)).toBeAttached();
  const changed = await changedPoolFields(page, selector, () => inputs.first().evaluate(el => (el as HTMLInputElement).click()));
  await expect(inputs.first()).toBeChecked();
  await expect(inputs.nth(1)).not.toBeChecked();
  expect(changed.filter(index => index !== 0)).toEqual([]);
}

export const poolClockStart = Date.UTC(2026, 11, 18, 14, 15, 54);
export const poolTokenDeadline = poolClockStart + 7_100;

export async function checkPoolCountdown(page: Page, cards: string, token: string, expired: string, expect: typeof playwrightExpect) {
  const first = page.locator(cards).first();
  const label = first.locator(token);
  await expect(label).toBeVisible();
  await expect(label).not.toHaveText(expired);
  await page.evaluate(() => document.fonts.ready);
  const before = await first.boundingBox();
  const changed = await changedPoolFields(page, `${cards} .relay-selection-control input`, async () => {
    await page.clock.fastForward(7_500);
    await expect(label).toHaveText(expired);
  });
  expect(changed).toEqual([]);
  expect(await first.boundingBox()).toEqual(before);
}
