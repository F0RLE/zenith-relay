import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function checkProxyGrid(cells: Locator, expect: typeof playwrightExpect) {
  await expect(cells).toHaveCount(4);
  const grid = await cells.evaluateAll(elements => elements.map(element => {
    const { x, y, width } = element.getBoundingClientRect();
    const style = getComputedStyle(element);
    return {
      x, y, width, centered: style.justifyContent === "center" && style.textAlign === "center",
      seams: [style.borderTopWidth, style.borderLeftWidth],
    };
  }));
  expect(grid.map(cell => cell.seams)).toEqual([["0px", "0px"], ["0px", "1px"], ["1px", "0px"], ["1px", "1px"]]);
  expect(grid.every(cell => cell.centered)).toBe(true);
  expect(Math.max(...grid.map(cell => cell.width)) - Math.min(...grid.map(cell => cell.width))).toBeLessThanOrEqual(1);
  expect(grid[0]!.y).toBe(grid[1]!.y);
  expect(grid[2]!.y).toBe(grid[3]!.y);
  expect(grid[2]!.y).toBeGreaterThan(grid[0]!.y);
  expect(grid[1]!.x).toBeGreaterThan(grid[0]!.x);
}

export async function checkProxyAddress(scope: Locator, endpoint: string, expect: typeof playwrightExpect) {
  const host = scope.locator(".proxy-address-host");
  const port = scope.locator(".proxy-address-port");
  await expect(host).toHaveCSS("text-overflow", "ellipsis");
  await expect(port).toHaveText(endpoint.slice(endpoint.lastIndexOf(":")));
  await host.hover();
  await expect(port).toBeInViewport({ ratio: 1 });
  await expect(scope.page().getByRole("tooltip")).toHaveText(endpoint);
}
