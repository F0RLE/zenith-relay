import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function checkKeyboardHintScroll(root: Locator, expect: typeof playwrightExpect) {
  const page = root.page();
  await root.evaluate(host => {
    const viewport = document.createElement("div");
    viewport.id = "keyboard-scroll-fixture";
    viewport.style.cssText = "position:fixed;inset:120px auto auto 20px;width:260px;height:160px;overflow:auto;z-index:999";
    const before = document.createElement("button");
    before.id = "keyboard-before";
    before.textContent = "Before";
    const spacer = document.createElement("div");
    spacer.style.height = "400px";
    const anchor = document.createElement("button");
    anchor.id = "keyboard-scroll-anchor";
    anchor.textContent = "Details";
    anchor.setAttribute("data-relay-tooltip", "Synthetic keyboard explanation");
    viewport.append(before, spacer, anchor);
    host.append(viewport);
  });
  const before = page.locator("#keyboard-before");
  const anchor = page.locator("#keyboard-scroll-anchor");
  const viewport = page.locator("#keyboard-scroll-fixture");
  const hint = page.getByRole("tooltip", { name: "Synthetic keyboard explanation" });
  for (let activation = 0; activation < 3; activation++) {
    await before.focus();
    await page.keyboard.press("Tab");
    await expect(anchor).toBeFocused();
    await expect.poll(() => viewport.evaluate(node => node.scrollTop)).toBeGreaterThan(0);
    await expect(hint).toBeVisible();
    // A stationary pointer can receive rollover events as the content scrolls.
    await viewport.dispatchEvent("mouseover");
    await viewport.evaluate(node => node.scrollTop -= 10);
    await expect.poll(() => viewport.evaluate(node => node.scrollTop)).toBeGreaterThan(0);
    await expect(hint).toBeVisible();
    await expect(anchor).toHaveAttribute("aria-describedby", await hint.getAttribute("id") as string);
    await viewport.evaluate(node => node.scrollTop = 0);
    await expect(hint).toHaveCount(0);
    await expect(anchor).not.toHaveAttribute("aria-describedby");
  }
  await anchor.blur();
  // Finish the automatic scroll before starting the hover delay.
  await anchor.scrollIntoViewIfNeeded();
  await expect(anchor).toBeInViewport();
  await anchor.hover();
  await expect(hint).toBeVisible();
  await viewport.evaluate(node => node.scrollTop -= 10);
  await expect(hint).toHaveCount(0);
}
