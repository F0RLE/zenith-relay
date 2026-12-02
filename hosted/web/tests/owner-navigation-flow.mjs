import { expect } from "@playwright/test";
import { join } from "node:path";

export async function openOwnerSection(page, name) {
  const sidebar = page.locator("#hosted-sidebar");
  const menu = page.getByRole("button", { name: "Menu", exact: true });
  await expect(sidebar).toBeAttached();
  if (await menu.isVisible() && await menu.getAttribute("aria-expanded") === "false") await menu.click();
  await sidebar.getByRole("link", { name, exact: true }).click();
}

export async function checkOwnerNavigation(page, origin, shots) {
  const sidebar = await page.locator("#hosted-sidebar").elementHandle();
  const main = page.locator("#hosted-content");
  const service = main.getByRole("region", { name: "Service management" });
  const reloads = [];
  const record = request => {
    const { pathname } = new URL(request.url());
    if (request.isNavigationRequest() ||
      ["/api/hosted/v1/public/config", "/api/hosted/v1/admin/overview"].includes(pathname)) reloads.push(pathname);
  };
  const intact = async () => {
    expect(reloads).toEqual([]);
    expect(await sidebar.evaluate(el => el === document.getElementById("hosted-sidebar"))).toBe(true);
    await expect(page.locator(".integration-unavailable")).toHaveCount(0);
  };
  const heading = name => main.getByRole("heading", { level: 1, name, exact: true });
  const visit = async (name, path) => {
    await openOwnerSection(page, name);
    await expect(page).toHaveURL(origin + path);
    await expect(heading(name)).toBeVisible();
    await intact();
  };
  const hold = Promise.withResolvers();
  const usageRequests = url => url.pathname === "/api/hosted/v1/admin/usage/requests";
  page.on("request", record);
  try {
    await expect(service).toHaveCount(0);
    await page.route(usageRequests, async route => {
      await hold.promise;
      await route.fulfill({ status: 503, json: { error: { code: "admin_unavailable" } } });
    }, { times: 1 });
    try {
      await Promise.all([page.waitForRequest(request => usageRequests(new URL(request.url()))), visit("Usage", "/admin/usage")]);
      await expect(main.getByRole("status")).toBeVisible();
    } finally { hold.resolve(); }
    await expect(main.getByRole("alert")).toBeVisible();
    await main.getByRole("button", { name: "Retry", exact: true }).click();
    await expect(main.getByText("No requests found", { exact: true })).toBeVisible();
    const day = main.getByRole("button", { name: "24 hours", exact: true });
    await day.click();
    await expect(page).toHaveURL(origin + "/admin/usage?hours=24");
    await page.goBack();
    await expect(day).toHaveAttribute("aria-pressed", "false");
    await page.goForward();
    await expect(day).toHaveAttribute("aria-pressed", "true");
    await intact();

    await visit("Connections", "/admin/connections");
    const api = main.getByRole("button", { name: "API sources", exact: true });
    await api.click();
    await expect(page).toHaveURL(origin + "/admin/connections?tab=api");
    await page.goBack();
    await expect(api).toHaveAttribute("aria-pressed", "false");
    await page.goForward();
    await expect(api).toHaveAttribute("aria-pressed", "true");
    await intact();

    await visit("Pool", "/admin/pools");
    const models = main.getByRole("button", { name: "Models", exact: true });
    await models.click();
    await expect(page).toHaveURL(origin + "/admin/pools?tab=models");
    await page.goBack();
    await expect(models).toHaveAttribute("aria-pressed", "false");
    await intact();

    await visit("Notifications", "/admin/notifications");
    await visit("Payment methods", "/admin/payment-methods");
    await visit("Profile", "/admin/profile");
    await expect(service.getByRole("link")).toHaveText(["Service readiness", "Operations", "Refunds", "Referral program"]);
    await service.getByRole("link", { name: "Operations", exact: true }).click();
    await expect(page).toHaveURL(origin + "/admin/operations");
    await expect(heading("Operations")).toBeVisible();
    await expect(page.locator('#hosted-sidebar a[href="/admin/profile"]')).toHaveAttribute("aria-current", "location");

    await page.setViewportSize({ width: 320, height: 740 });
    await visit("Profile", "/admin/profile");
    await expect(page.getByRole("button", { name: "Menu", exact: true })).toHaveAttribute("aria-expanded", "false");
    expect(await service.evaluate(el => [...el.querySelectorAll("a")].every(a => {
      const { left, right, height } = a.getBoundingClientRect();
      return left >= 0 && right <= innerWidth && height >= 44;
    }))).toBe(true);
    if (shots) {
      await service.scrollIntoViewIfNeeded();
      await page.screenshot({ path: join(shots, "owner-profile-service-mobile.png") });
    }

    await page.setViewportSize({ width: 1080, height: 720 });
    const [otherTab] = await Promise.all([
      page.context().waitForEvent("page", { timeout: 5000 }),
      page.locator('#hosted-sidebar a[href="/admin/overview"]').click({ button: "middle" }),
    ]);
    try { await expect(otherTab).toHaveURL(origin + "/admin/overview"); }
    finally { await otherTab.close(); }
    await expect(page).toHaveURL(origin + "/admin/profile");
    await intact();
  } finally {
    page.off("request", record);
    await sidebar.dispose();
    await page.setViewportSize({ width: 1080, height: 720 });
  }
}
