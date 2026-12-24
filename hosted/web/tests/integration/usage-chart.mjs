import { expect } from "@playwright/test";

export async function expectEmptyUsageCharts(page, owner = false) {
  const charts = page.locator(".overview-chart-stack");
  await expect(charts.getByRole("heading", { level: 2 })).toHaveText([
    "Token usage", "Performance", "Requests", owner ? "Profit" : "API charges",
  ]);
  await expect(charts.getByRole("img")).toHaveCount(4);
  await expect(charts.locator(".overview-chart-summary")).toHaveText(["0", "—", "0", owner ? "—" : "$0.00"]);
  await expect(charts.locator(".performance .overview-chart-empty")).toHaveText("No measurements");
  await expect(charts.locator(".performance .overview-chart-dot")).toHaveCount(0);
  await expect(charts.getByRole("link")).toHaveCount(0);
}

export async function openLatestRequestsInterval(page) {
  const plot = page.getByRole("link", { name: "Requests: time chart", exact: true });
  const sidebar = await page.locator("#hosted-sidebar").elementHandle();
  // Scrolling dismisses the tooltip; bring the plot into view before selecting.
  try {
    await plot.scrollIntoViewIfNeeded();
    await plot.focus();
    await plot.press("End");
    await expect(page.locator(".requests.overview-chart").getByRole("tooltip")).toBeVisible();
    await plot.press("Enter");
    await expect(page.getByRole("heading", { level: 1, name: "Usage", exact: true })).toBeVisible();
    expect(await sidebar.evaluate(element => element === document.getElementById("hosted-sidebar"))).toBe(true);
  } finally { await sidebar.dispose(); }
}
