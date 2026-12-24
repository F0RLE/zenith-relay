import type { Locator, expect as playwrightExpect } from "@playwright/test";
import type { RequestTone } from "../usage/RequestStatus";

export async function expectRequestGlyph(parent: Locator, expect: typeof playwrightExpect, tone: RequestTone, size: 16 | 20) {
  const icon = parent.locator(`svg[data-icon="request-${tone}"]`);
  await expect(icon).toBeVisible();
  await expect(icon).toHaveAttribute("aria-hidden", "true");
  await expect(icon).toHaveCSS("width", `${size}px`);
  await expect(icon).toHaveCSS("height", `${size}px`);
  await expect(icon).toHaveCSS("stroke-width", "1.5px");
  expect(await icon.evaluate(element => {
    const svg = element as SVGSVGElement;
    const box = svg.getBBox();
    return box.width > 0 && box.height > 0 && box.x >= 0 && box.y >= 0
      && box.x + box.width <= svg.viewBox.baseVal.width && box.y + box.height <= svg.viewBox.baseVal.height;
  })).toBe(true);
  if (tone === "warning" || tone === "failed") {
    await expect(icon).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    const fill = await icon.evaluate(svg => getComputedStyle(svg).color);
    await expect(icon.locator("path").first()).toHaveCSS("fill", fill);
    const mark = await icon.locator("path").last().evaluate(path => getComputedStyle(path).stroke);
    expect([fill, "none"]).not.toContain(mark);
  }
}

/** The same receipt opens in place, with identifiers available only on demand. */
export async function openReceiptDetails(dialog: Locator, expect: typeof playwrightExpect) {
  const receipt = dialog.locator(".request-receipt");
  const summary = receipt.locator(".request-technical-details > summary");
  await expect(dialog.page().getByRole("dialog")).toHaveCount(1);
  await expect(receipt.locator(".request-ledger")).toHaveCount(1);
  await expect(receipt.locator(".request-details-header .request-amount dd")).not.toHaveText("");
  await expect(receipt.locator(".request-token-split")).toBeVisible();
  await expect(receipt.getByRole("link")).toHaveCount(0);
  await expect(receipt.locator(".request-details-status")).not.toHaveText("");
  await expect(receipt.locator(".request-technical-body")).toHaveCount(0);
  expect(await receipt.evaluate(node => {
    const usage = node.querySelector(".request-token-details")!.getBoundingClientRect();
    const bar = node.querySelector(".request-token-split")!.getBoundingClientRect();
    if (Math.abs(bar.width - usage.width) > 1 || bar.height !== 5) return false;
    const metrics = node.querySelector(".request-details-metrics")!.getBoundingClientRect();
    return node.clientWidth > 600 ? usage.right < metrics.left && Math.abs(metrics.top - usage.top) < 1
      : metrics.top > usage.bottom && Math.abs(metrics.left - usage.left) < 1;
  })).toBe(true);
  await summary.press("Enter");
  await expect(receipt.locator(".request-id-list .request-id button").first()).toBeVisible();
  await expect(summary).toBeFocused();
  await expect(dialog.page().getByRole("dialog")).toHaveCount(1);
  const model = await receipt.locator(".request-details-model h3").innerText();
  await expect(receipt.getByText(model, { exact: true })).toHaveCount(1);
  expect(await receipt.locator("table, dl, dd, .request-breakdown, .request-details-header, .request-technical-body").evaluateAll(elements =>
    elements.filter(el => el.scrollWidth > el.clientWidth + 1).map(el => ({
      element: el.className || el.parentElement?.className || el.previousElementSibling?.textContent,
      width: el.clientWidth, content: el.scrollWidth,
    })))).toEqual([]);
}
