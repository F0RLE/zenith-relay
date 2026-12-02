import { expect } from "@playwright/test";

export async function openLatestRequestsInterval(page) {
  const plot = page.getByRole("link", { name: "Requests: time chart", exact: true });
  // Scrolling dismisses the tooltip; bring the plot into view before selecting.
  await plot.scrollIntoViewIfNeeded();
  await plot.focus();
  await plot.press("End");
  await expect(page.locator(".requests.hosted-chart").getByRole("tooltip")).toBeVisible();
  await plot.press("Enter");
}
