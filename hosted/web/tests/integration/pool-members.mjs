import { expect } from "@playwright/test";
import { join } from "node:path";

export function poolModelsTab(owner) {
  return owner.getByRole("button", { name: "Model rules", exact: true });
}

export function openPoolModel(owner, model) {
  return owner.getByRole("region", { name: "Models", exact: true })
    .getByRole("button", { name: `Configure ${model}`, exact: true }).click();
}

export function modelAccess(owner, model) {
  return owner.getByRole("table", { name: "Models", exact: true })
    .getByRole("switch", { name: `Access: ${model}`, exact: true });
}

export async function addPoolModel(owner, source, model, retryEndpoint) {
  const header = owner.locator("header.owner-section-header:visible .relay-page-actions");
  const open = header.getByRole("button", { name: "Add member", exact: true });
  await expect(header.getByRole("button")).toHaveCount(1);
  await expect(owner.getByRole("button", { name: "Add member", exact: true })).toHaveCount(1);
  await expect(open).toHaveText("Add");
  await expect(open.locator("svg")).toHaveAttribute("data-icon", "add");
  await open.click();
  const picker = owner.getByRole("dialog", { name: "Add connections to pool", exact: true });
  const add = picker.getByRole("button", { name: "Add to pool", exact: true });
  const search = picker.getByRole("searchbox", { name: "Search saved connections", exact: true });
  await expect(add).toBeDisabled();
  await expect(search).toBeFocused();
  await search.fill("not-a-verified-model");
  await expect(picker.getByText("No matching connections", { exact: true })).toBeVisible();
  await expect(add).toBeDisabled();
  await search.fill(model.toUpperCase());
  await picker.getByRole("checkbox", { name: `${source} ${model}`, exact: true }).check();
  if (retryEndpoint) await confirmWithLostReply(owner, picker, retryEndpoint);
  else await add.click();
  await expect(picker).toBeHidden();
  await expect(open).toBeEnabled();
  const member = owner.getByRole("article", { name: source, exact: true });
  await expect(member).toHaveAttribute("data-in-pool", "true");
  await expect(member.getByRole("button", { name: "Remove from pool", exact: true })).toBeVisible();
}

export async function addPoolModelFromConnection(owner, source, model, endpoint) {
  const card = owner.getByRole("article", { name: source, exact: true });
  const open = card.getByRole("button", { name: "Add to pool", exact: true });
  const picker = owner.getByRole("dialog", { name: "Add connections to pool", exact: true });
  const memberModel = picker.getByRole("checkbox", { name: `${source} ${model}`, exact: true });
  await open.click();
  await expect(memberModel).toBeEnabled();
  await expect(memberModel).not.toBeChecked();
  await expect(picker.getByRole("button", { name: "Add to pool", exact: true })).toBeDisabled();
  await owner.keyboard.press("Escape");
  await expect(open).toBeFocused();
  await expect(card).toHaveAttribute("data-in-pool", "false");
  await open.click();
  await memberModel.check();
  await confirmWithLostReply(owner, picker, endpoint);
  await expect(picker).toBeHidden();
  await expect(card).toHaveAttribute("data-in-pool", "true");
  await owner.reload();
  await expect(card).toHaveAttribute("data-in-pool", "true");
  await owner.getByRole("link", { name: "Pool", exact: true }).click();
  await expect(owner.getByRole("article", { name: source, exact: true })).toHaveAttribute("data-in-pool", "true");
}

async function confirmWithLostReply(owner, picker, endpoint) {
  const reply = Promise.withResolvers();
  let first;
  await owner.route(endpoint, async route => {
    first = route.request().postDataJSON();
    try {
      const response = await route.fetch();
      expect(response.status()).toBe(200);
      await response.dispose();
      await reply.promise;
    } finally { await route.abort("failed"); }
  }, { times: 1 });
  const add = picker.getByRole("button", { name: "Add to pool", exact: true });
  try {
    await add.click();
    await expect(add).toBeDisabled();
    await expect(picker.getByRole("button", { name: "Close", exact: true })).toBeDisabled();
    await owner.keyboard.press("Escape");
    await expect(picker).toBeVisible();
  } finally { reply.resolve(); }
  const retry = picker.getByRole("button", { name: "Retry", exact: true });
  await expect(retry).toBeVisible();
  await expect(add).toBeDisabled();
  const request = owner.waitForRequest(r => r.url() === endpoint && r.method() === "POST");
  await retry.click();
  expect((await request).postDataJSON()).toEqual(first);
}

export async function checkPoolActivity({ owner, customer, api, sourceId, model }) {
  const endpoint = api + "admin/pools/activity";
  expect((await fetch(endpoint)).status).toBe(401);
  expect((await customer.request.get(endpoint)).status()).toBe(401);
  expect((await owner.request.get(endpoint + "?source_id=" + sourceId)).status()).toBe(400);
  await owner.bringToFront();
  await owner.getByRole("button", { name: "Members", exact: true }).click();
  const response = await owner.request.get(endpoint);
  expect(response.headers()["cache-control"]).toBe("no-store");
  expect((await response.json()).data).toEqual({ strategy: "automatic", member_order: [], items: [
    { source_id: sourceId, source: "Test connection", model, requests: 1 },
  ] });
  const card = owner.getByRole("article", { name: "Test connection", exact: true });
  const running = owner.getByText(`In progress (1): ${model}`, { exact: true });
  await expect(card).toHaveAttribute("data-current", "true");
  await expect(running).toBeVisible();
  await expect(owner.locator(".owner-pool-runtime").getByText("Automatic", { exact: true })).toHaveCount(0);
  await expect(owner.getByRole("button", { name: "Pool rotation settings", exact: true })).toBeEnabled();
  await expect(owner.getByRole("button", { name: /request speed/i })).toHaveCount(0);
  await expect(owner.locator(".owner-pool-runtime")).not.toContainText(/next/i);
  await expect(owner.getByRole("searchbox")).toHaveCount(0);
  const toolbar = owner.locator(".owner-pool-toolbar .owner-pool-actions");
  const spend = toolbar.getByRole("button", { name: "Source spending", exact: true });
  const costs = card.locator(".owner-source-costs");
  await expect(spend).toHaveAttribute("aria-pressed", "true");
  await expect(costs.locator("time")).toBeVisible();
  await spend.click();
  await expect(costs).toHaveCount(0);
  await spend.click();
  await expect(spend).toHaveAttribute("aria-pressed", "true");
  await expect(costs.locator("time")).toBeVisible();
  await expect(costs.locator("dd").first()).toContainText("USD");
  const [freshRules, freshCosts] = await Promise.all([
    owner.waitForResponse(api + "admin/pools/model-rules"),
    owner.waitForResponse(api + `admin/connections/${sourceId}/purchase-limit`),
    toolbar.getByRole("button", { name: "Refresh connections", exact: true }).click(),
  ]);
  expect(freshRules.ok() && freshCosts.ok()).toBe(true);
  await spend.click();
  await expect(costs).toHaveCount(0);
  await expect(running).toBeVisible();
  const offline = route => route.fulfill({ status: 503 });
  await owner.route(endpoint, offline);
  try {
    await expect(owner.getByText("Activity not received yet", { exact: true })).toBeVisible();
    await expect(card).not.toHaveAttribute("data-current", "true");
    await expect(running).toHaveCount(0);
  } finally {
    await owner.unroute(endpoint, offline);
  }
  await expect(card).toHaveAttribute("data-current", "true");
  const previous = owner.viewportSize();
  if (process.env.RELAY_TEST_CATALOG_CAPTURE) {
    const prefs = await owner.evaluate(() => ["relay-hosted-theme", "relay-hosted-locale"].map(key => [key, localStorage.getItem(key)]));
    for (const [width, theme, locale] of [[320, "dark", "en"], [1024, "light", "ru"]]) {
      await owner.setViewportSize({ width, height: 760 });
      await owner.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await owner.evaluate(([theme, locale]) => {
        localStorage.setItem("relay-hosted-theme", theme);
        localStorage.setItem("relay-hosted-locale", locale);
      }, [theme, locale]);
      await owner.reload();
      await expect(owner.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
      await expect(owner.locator(".hosted-entry")).toHaveAttribute("lang", locale);
      await expect(card).toHaveAttribute("data-current", "true");
      expect(await owner.locator(".owner-pool-active-models > span").evaluate(el =>
        el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await owner.screenshot({
        path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `pool-active-${width}-${theme}.png`), fullPage: true,
      });
    }
    await owner.evaluate(prefs => {
      for (const [key, value] of prefs) {
        if (value === null) localStorage.removeItem(key); else localStorage.setItem(key, value);
      }
    }, prefs);
    await owner.reload();
  }
  if (previous) await owner.setViewportSize(previous);
  await owner.emulateMedia({ colorScheme: null, reducedMotion: null });
  await poolModelsTab(owner).click();
  const detail = owner.getByRole("region", { name: model, exact: true });
  if (!await detail.isVisible()) await openPoolModel(owner, model);
}
