import { expect } from "@playwright/test";
import { join } from "node:path";

export async function expectWorkspaceSuccess(page, message) {
  const notice = page.getByRole("status", { name: message, exact: true });
  await expect(notice).toBeVisible();
  await expect(notice).toHaveText(message);
}

export async function openWorkspaceProblem(page, brief, title = brief) {
  const notice = page.getByRole("status", { name: brief, exact: true });
  await notice.getByRole("button", { name: "Show error details", exact: true }).click();
  const problem = page.getByRole("dialog", { name: title, exact: true });
  await expect(problem).toBeVisible();
  return problem;
}

export async function openOwnerSection(page, name) {
  const sidebar = page.locator("#hosted-sidebar");
  const menu = page.getByRole("button", { name: "Menu", exact: true });
  await expect(sidebar).toBeAttached();
  if (await menu.isVisible() && await menu.getAttribute("aria-expanded") === "false") await menu.click();
  await sidebar.getByRole("link", { name, exact: true }).click();
}

export async function openPaymentMethods(owner, origin, ownerRead) {
  const url = origin + "/admin/payment-methods";
  if ((await ownerRead()).runtime_workspace) {
    // The persistent workspace keeps checkout off the sidebar during qualification.
    await owner.goto(url);
    const sidebar = owner.locator("#hosted-sidebar");
    await expect(sidebar).toBeAttached();
    await expect(sidebar.locator('a[href="/admin/payment-methods"]')).toHaveCount(0);
  } else {
    await openOwnerSection(owner, "Payment methods");
  }
  await expect(owner).toHaveURL(url);
  await expect(owner.getByRole("heading", { name: "Payment methods", exact: true })).toBeVisible();
}

export async function checkOwnerNavigation(page, origin, shots) {
  const sidebar = await page.locator("#hosted-sidebar").elementHandle();
  const main = page.locator("#hosted-content");
  const security = main.locator("#security");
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
    await expect(security).toHaveCount(0);
    await page.route(usageRequests, async route => {
      await hold.promise;
      await route.fulfill({ status: 503, json: { error: { code: "admin_unavailable" } } });
    }, { times: 1 });
    try {
      await Promise.all([page.waitForRequest(request => usageRequests(new URL(request.url()))), openOwnerSection(page, "Usage")]);
      await expect(page).toHaveURL(origin + "/admin/usage");
      await expect(page.locator('#hosted-sidebar a[href="/admin/usage"]')).toHaveAttribute("aria-busy", "true");
      await expect(heading("Overview")).toBeVisible();
      await expect(heading("Usage")).toBeHidden();
      await intact();
    } finally { hold.resolve(); }
    await expect(heading("Usage")).toBeVisible();
    await expect(main.getByRole("alert")).toBeVisible();
    await main.getByRole("button", { name: "Retry", exact: true }).click();
    await expect(main.getByText("No requests found", { exact: true })).toBeVisible();
    await visit("Connections", "/admin/connections");
    const refresh = Promise.withResolvers();
    await page.route(usageRequests, async route => { await refresh.promise; await route.continue(); }, { times: 1 });
    try {
      await Promise.all([page.waitForRequest(request => usageRequests(new URL(request.url()))), visit("Usage", "/admin/usage")]);
      await expect(main.getByText("No requests found", { exact: true })).toBeVisible();
    } finally { refresh.resolve(); }
    const period = main.getByRole("combobox", { name: "Period, UTC" });
    await period.click();
    await page.getByRole("option", { name: "Last 24 hours" }).click();
    await expect(page).toHaveURL(origin + "/admin/usage?hours=24");
    await page.goBack();
    await expect(period).toHaveText("7 days");
    await page.goForward();
    await expect(period).toHaveText("24 hours");
    await intact();

    await visit("Connections", "/admin/connections");
    const api = main.getByRole("button", { name: "API sources", exact: true });
    await expect(api).toHaveAttribute("aria-pressed", "true");
    await expect(main.getByRole("searchbox")).toBeEnabled();
    const proxyTab = main.getByRole("button", { name: "Proxies", exact: true });
    await proxyTab.click();
    await expect(page).toHaveURL(origin + "/admin/connections?tab=proxies");
    await page.goBack();
    await expect(api).toHaveAttribute("aria-pressed", "true");
    await page.goForward();
    await expect(proxyTab).toHaveAttribute("aria-pressed", "true");
    await intact();

    const toolbar = main.locator('.owner-connection-controls[data-layout="proxies"] .connection-command-bar');
    const search = toolbar.getByRole("searchbox");
    await expect(search).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    await expect(search).toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
    await expect(toolbar.getByRole("button", { name: "Refresh connections" })).toBeVisible();
    if (shots) await page.screenshot({ path: join(shots, "owner-proxies.png") });

    await expect(main.getByRole("group", { name: "Connections sections" }).getByRole("button")).toHaveText(["API sources", "Proxies", "Trash"]);
    await main.getByRole("button", { name: "Trash", exact: true }).click();
    await expect(main.getByRole("searchbox")).toBeEnabled();
    await intact();

    await visit("Pool", "/admin/pools");
    const models = main.getByRole("button", { name: "Model rules", exact: true });
    await models.click();
    await expect(page).toHaveURL(origin + "/admin/pools?tab=models");
    await page.goBack();
    await expect(models).toHaveAttribute("aria-pressed", "false");
    await intact();

    await visit("Notifications", "/admin/notifications");
    // Exercise the HTTPS capability split on the disposable HTTP installation.
    // POST goes to the real fixture; only the advertised sandbox controls differ.
    const checkout = origin + "/api/hosted/v1/admin/payment-methods";
    const advertiseDraftOnly = async route => {
      if (route.request().method() !== "GET") return route.continue();
      const response = await route.fetch();
      expect(response.status()).toBe(200);
      const body = await response.json();
      expect(body.data.adapters).toEqual([]);
      expect(body.data.draft_editable).toBe(true);
      body.data.editable = false;
      await route.fulfill({ json: body });
    };
    await page.route(checkout, advertiseDraftOnly);
    try {
      await visit("Payment methods", "/admin/payment-methods");
      const limit = main.getByRole("spinbutton", { name: "Open invoice limit" });
      await expect(limit).toBeEnabled();
      await expect(main.getByRole("button", { name: "Check draft" })).toHaveCount(0);
      await expect(main.getByRole("button", { name: "Publish", exact: true })).toHaveCount(0);
      const next = (await limit.inputValue()) === "2" ? "3" : "2";
      await limit.fill(next);
      await main.getByRole("button", { name: "Save draft" }).click();
      await expectWorkspaceSuccess(page, "Draft saved.");
      await visit("Notifications", "/admin/notifications");
      await visit("Payment methods", "/admin/payment-methods");
      await expect(limit).toHaveValue(next);
      if (shots) await page.screenshot({ path: join(shots, "owner-payment-preferences.png") });
    } finally { await page.unroute(checkout, advertiseDraftOnly); }
    await visit("Profile", "/admin/profile");
    await expect(security).toBeVisible();
    await expect(page.getByRole("link", { name: "Operations", exact: true })).toHaveCount(0);
    await expect(main.getByRole("region", { name: "Active sessions", exact: true })).toBeVisible();
    const legacyOperations = await page.request.get(origin + "/admin/operations", { maxRedirects: 0 });
    expect(legacyOperations.status()).toBe(303);
    expect(legacyOperations.headers().location).toBe("/admin/profile");

    await page.setViewportSize({ width: 320, height: 740 });
    await visit("Connections", "/admin/connections");
    await expect(api).toHaveAttribute("aria-pressed", "true");
    await expect(main.getByRole("searchbox", { name: "Search connections", exact: true })).toBeVisible();
    expect(await main.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    await visit("Profile", "/admin/profile");
    await expect(page.getByRole("button", { name: "Menu", exact: true })).toHaveAttribute("aria-expanded", "false");
    expect(await security.evaluate(el => el.getBoundingClientRect().right <= innerWidth)).toBe(true);
    if (shots) {
      await security.scrollIntoViewIfNeeded();
      await page.screenshot({ path: join(shots, "owner-profile-security-mobile.png") });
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
