import { expect } from "@playwright/test";
import { join } from "node:path";

export const balanceLink = page => page.locator(".hosted-tools .hosted-balance");
const sections = page => page.getByRole("navigation", { name: "Sections", exact: true });
const menu = page => page.getByRole("button", { name: "Menu", exact: true });

export async function openCustomerMenu(page) {
  await expect(balanceLink(page)).toBeVisible();
  if (await menu(page).isVisible()) await menu(page).click();
}

export async function navigateCustomer(page, name) {
  await openCustomerMenu(page);
  await sections(page).getByRole("link", { name, exact: true }).click();
}

export async function checkCabinetSwitch({ owner, customer, origin }) {
  const cookie = async (page, name) => (await page.context().cookies(origin)).find(item => item.name === name);
  const context = await owner.context().browser().newContext({
    viewport: { width: 1440, height: 900 },
    locale: "en-US",
    storageState: { origins: [], cookies: [
      await cookie(owner, "__Host-relay_admin"),
      await cookie(customer, "__Host-relay_customer"),
    ] },
  });
  try {
    const admin = await context.newPage();
    await admin.goto(origin + "/admin/profile");
    const open = admin.getByRole("link", { name: "Customer dashboard (opens in a new tab)", exact: true });
    const account = `${origin}/api/hosted/v1/account`;
    const workspace = (await (await customer.request.get(account)).json()).data.workspace_id;
    const [cabinet] = await Promise.all([context.waitForEvent("page"), open.click()]);
    await expect(cabinet).toHaveURL(origin + "/admin/profile?open=cabinet");
    await cabinet.getByRole("link", { name: "Open current account", exact: true }).click();
    await expect(cabinet).toHaveURL(origin + "/app/profile#security");
    expect((await (await cabinet.request.get(account)).json()).data.workspace_id).toBe(workspace);
    const links = cabinet.locator(".sidebar-account-nav").getByRole("link");
    await expect(links).toHaveText(["Profile", "Admin dashboard", "API docs"]);
    await cabinet.getByRole("link", { name: "Admin dashboard", exact: true }).click();
    await expect(cabinet.locator('[data-workspace="owner"]')).toBeVisible();
    await expect(cabinet).toHaveURL(origin + "/admin/overview");
    await expect(admin).toHaveURL(origin + "/admin/profile");

    await context.clearCookies({ name: "__Host-relay_admin" });
    await cabinet.goto(origin + "/app/overview?from=admin");
    await expect(links).toHaveText(["Profile", "API docs"]);
  } finally {
    await context.close();
  }
}

export async function setWorkspaceLanguage(page, locale) {
  const trigger = page.locator(".language-trigger");
  await trigger.click();
  await trigger.press(locale[0]);
  await trigger.press("Enter");
  await expect(page.locator(".hosted-app")).toHaveAttribute("lang", locale);
}

export async function checkCustomerShell({ mobile, desktop, origin, referralsEnabled, apiEnabled }) {
  const shell = mobile.locator('.hosted-app[data-workspace="customer"]');
  await expect(shell).toBeVisible();
  await expect(menu(mobile)).toHaveAttribute("aria-expanded", "false");
  await menu(mobile).press("Enter");
  const drawer = mobile.getByRole("dialog", { name: "Navigation", exact: true });
  await expect(drawer).toBeVisible();
  await expect(sections(mobile).getByRole("link")).toHaveText([
    "Overview", "API keys", "Usage", "Models", "Status",
    ...(apiEnabled ? ["Connect an app", "Send your first request"] : []), "Profile", "API docs",
  ]);
  await expect(drawer.getByRole("link", { name: "Overview" })).toHaveAttribute("aria-current", "page");
  await expect(drawer.locator(".sidebar-account-nav").getByRole("link")).toHaveText(["Profile", "API docs"]);
  const logo = drawer.getByRole("link", { name: /, home$/ });
  await expect(logo).toHaveAttribute("href", "/");
  await expect(logo).toBeFocused();
  await mobile.keyboard.press("Shift+Tab");
  await expect(drawer.getByRole("link", { name: "API docs", exact: true })).toBeFocused();
  await expect(drawer.getByRole("button", { name: "Sign out", exact: true })).toHaveCount(0);
  await mobile.keyboard.press("Escape");
  await expect(menu(mobile)).toBeFocused();
  await expect(drawer).toHaveCount(0);
  const header = mobile.locator(".hosted-tools");
  await expect(header.getByLabel("Profile", { exact: true })).toHaveCount(0);
  for (const control of [balanceLink(mobile), header.locator(".notification-button"), header.getByRole("combobox"), header.locator("[data-theme-toggle]")]) {
    await mobile.keyboard.press("Tab");
    await expect(control).toBeFocused();
  }

  const viewport = desktop.viewportSize();
  const sidebar = desktop.locator(".relay-sidebar");
  const collapse = sidebar.getByRole("button", { name: "Collapse menu", exact: true });
  const expand = sidebar.getByRole("button", { name: "Expand menu", exact: true });
  await desktop.setViewportSize({ width: 1024, height: 760 });
  await expect(sidebar.getByRole("link", { name: /, home$/ })).toHaveAttribute("href", "/");
  await collapse.press("Enter");
  await expect(sidebar).toHaveCSS("width", "56px");
  await expand.press("Enter");
  await expect(sidebar).toHaveCSS("width", "232px");
  await desktop.setViewportSize({ width: 940, height: 760 });
  await expect(sidebar).toHaveCSS("width", "56px");
  await navigateCustomer(desktop, "Models");
  await expect(collapse).toHaveCount(0);
  await expect(sections(desktop).getByRole("link", { name: "Models" })).toHaveAttribute("aria-current", "page");
  const heading = desktop.getByRole("heading", { name: "Models", level: 1, exact: true });
  await expect(heading).toBeVisible();
  await desktop.setViewportSize({ width: 640, height: 760 });
  await expect(sidebar).toHaveCSS("width", "56px");
  await expect(heading).toBeVisible();
  expect(await desktop.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  const capture = process.env.RELAY_TEST_CATALOG_CAPTURE;
  if (capture) await desktop.screenshot({ path: join(capture, "customer-640-rail.png") });
  await desktop.setViewportSize({ width: 1024, height: 760 });
  await expect(collapse).toBeVisible();
  await collapse.press("Enter");
  await navigateCustomer(desktop, "Overview");
  await expect(expand).toBeVisible();
  await expect(desktop).toHaveURL(url => url.origin === origin && url.pathname === "/app/overview");
  if (viewport) await desktop.setViewportSize(viewport);

  await navigateCustomer(mobile, "Profile");
  const profile = mobile.getByRole("main");
  await expect(profile.locator(".customer-profile-section").getByRole("heading", { level: 2 }))
    .toHaveText(["Balance", "Invitations", "Account & security"]);
  const referrals = profile.getByRole("region", { name: "Invitations", exact: true });
  const copyInvitation = referrals.getByRole("button", { name: "Copy link", exact: true });
  if (referralsEnabled) await expect(copyInvitation).toBeEnabled();
  else {
    await expect(referrals.getByText("Invitations disabled", { exact: true })).toBeVisible();
    await expect(copyInvitation).toHaveCount(0);
  }
  await expect(profile.getByRole("heading", { name: "Two-factor authentication", exact: true })).toBeVisible();
  await expect(profile.getByRole("region", { name: "Account & security", exact: true })
    .getByRole("button", { name: "Sign out", exact: true })).toBeVisible();
  await expect(profile.getByRole("heading", { name: "Browser sessions", exact: true })).toHaveCount(0);
  await balanceLink(mobile).click();
  await expect(mobile).toHaveURL(origin + "/app/profile#balance");
  await expect(profile.locator("section#balance")).toBeFocused();
  await expect(profile.getByText("Available balance", { exact: true })).toBeInViewport({ ratio: 1 });
  await navigateCustomer(mobile, "Overview");

  const theme = mobile.locator("[data-theme-toggle]");
  const before = await shell.getAttribute("data-theme");
  const changed = before === "light" ? "dark" : "light";
  await theme.click();
  await expect(shell).toHaveAttribute("data-theme", changed);
  await navigateCustomer(mobile, "Models");
  await expect(shell).toHaveAttribute("data-theme", changed);
  await theme.click();
  await expect(shell).toHaveAttribute("data-theme", before);
  await navigateCustomer(mobile, "Overview");
  await mobile.evaluate(() => localStorage.removeItem("relay-hosted-theme"));

  if (capture) {
    await mobile.setViewportSize({ width: 320, height: 760 });
    await openCustomerMenu(mobile);
    await expect(drawer).toBeVisible();
    await mobile.screenshot({ path: join(capture, "customer-drawer-320.png") });
    await mobile.keyboard.press("Escape");
    await mobile.setViewportSize({ width: 360, height: 760 });
  }
}
