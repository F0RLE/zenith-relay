import type { Locator, expect as playwrightExpect } from "@playwright/test";

/** Each suite supplies its own Playwright instance, boot path and localized selectors. */
export async function checkRotationEditor(panel: Locator, round: Locator, weighted: Locator, expect: typeof playwrightExpect) {
  const editor = panel.locator(".pool-routing-editor");
  const settled = () => expect(editor).toHaveAttribute("aria-busy", "false");
  const enableWeights = async () => {
    await expect(weighted).not.toBeChecked();
    await weighted.click();
    await expect(weighted).toBeChecked();
    await settled();
  };
  await round.click();
  await enableWeights();
  await round.click();
  await settled();
  await expect(weighted).toBeChecked();

  const row = panel.getByRole("listitem").first();
  const inputs = row.getByRole("spinbutton");
  const [weight, limit, rpm] = [inputs.nth(0), inputs.nth(1), inputs.nth(2)];
  await expect(inputs).toHaveCount(3);
  await weight.fill("101");
  await settled();
  await expect(weight).toHaveValue("100");
  await limit.fill("4");
  await settled();
  await limit.selectText();
  await limit.press("-");
  await limit.press("Tab");
  await settled();
  await expect(limit).toHaveValue("4");
  await rpm.fill("17");
  await settled();
  await expect(rpm).toHaveValue("17");
  await limit.fill("");
  await settled();
  await expect(limit).toHaveValue("");
  await expect(limit).toHaveAttribute("aria-valuetext", /.+/);
  await round.press("End");
  await expect(panel.getByRole("radio").last()).toBeChecked();
  await expect(inputs).toHaveCount(2);
  await expect(inputs.last()).toHaveValue("17");
  await round.click();
  await enableWeights();
  await expect(weight).toHaveValue("100");
  await expect(limit).toHaveValue("");
  await expect(rpm).toHaveValue("17");
  await rpm.fill("");
  await settled();
  await expect(rpm).toHaveAttribute("aria-valuetext", /.+/);

  // Losing focus mid-drag must not leave a reorder armed for the next pointer release.
  const mouse = panel.page().mouse;
  const order = () => panel.getByRole("listitem").evaluateAll(rows => rows.map(item => item.getAttribute("data-member-id")));
  const before = await order();
  await row.locator(".pool-routing-handle").hover();
  await mouse.down();
  await expect(row).toHaveAttribute("data-dragging", "true");
  await panel.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(row).not.toHaveAttribute("data-dragging", "true");
  await panel.getByRole("listitem").nth(1).hover();
  await mouse.up();
  await settled();
  expect(await order()).toEqual(before);
}
