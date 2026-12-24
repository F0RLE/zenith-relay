import { expect } from "@playwright/test";
import { join } from "node:path";
import { poolModelsTab } from "./pool-members.mjs";

export async function checkPoolRotation({ owner, customer, endpoint, postOwner, list }) {
  const path = new URL("rotation", endpoint).href;
  const read = async () => {
    const response = await owner.request.get(path);
    expect(response.status()).toBe(200);
    expect(response.headers()["cache-control"]).toBe("no-store");
    return (await response.json()).data;
  };
  const initial = await read();
  expect(initial.mode).toBe("automatic");
  expect(initial.members.map(row => row.label).sort()).toEqual(["Second connection", "Test connection"]);
  const desired = initial.members.map(row => row.source_id).reverse();
  const draft = {
    operation_id: crypto.randomUUID(), scope_id: initial.scope_id, expected_revision: initial.revision,
    mode: "failover", member_order: desired,
  };
  expect((await customer.request.get(path)).status()).toBe(401);
  expect((await owner.request.get(path + "?scope=" + initial.scope_id)).status()).toBe(400);
  expect((await postOwner(path, draft, { client: customer.request })).status()).toBe(401);
  expect((await postOwner(path, draft, { site: "https://outside.invalid" })).status()).toBe(403);
  expect((await postOwner(path, draft, { token: "0".repeat(64) })).status()).toBe(403);
  expect((await postOwner(path, { ...draft, mode: "weighted_round_robin" })).status()).toBe(400);
  expect((await postOwner(path, { ...draft, mode: "subscription_expiry", member_order: [...desired].reverse() })).status()).toBe(400);
  expect((await postOwner(path, { ...draft, mode: "round_robin", member_order: [] })).status()).toBe(400);
  expect((await postOwner(path, { ...draft, member_order: [desired[0], desired[0]] })).status()).toBe(400);
  expect((await postOwner(path + "/options", draft)).status()).toBe(404);

  const catalog = await list();
  await owner.bringToFront();
  await owner.getByRole("button", { name: "Members", exact: true }).click();
  const toolbar = owner.getByRole("region", { name: "Members", exact: true });
  const opener = owner.getByRole("button", { name: "Pool rotation settings", exact: true });
  const dialog = owner.getByRole("dialog", { name: "Pool rotation settings", exact: true });
  const automatic = dialog.getByRole("radio", { name: "Automatic", exact: true });
  const expiry = dialog.getByRole("radio", { name: "Expiring first", exact: true });
  const roundRobin = dialog.getByRole("radio", { name: "Round robin", exact: true });
  const failover = dialog.getByRole("radio", { name: "Primary & reserve", exact: true });
  const save = dialog.getByRole("button", { name: "Save", exact: true });
  const rank = dialog.getByRole("list", { name: "Member order", exact: true });
  const labels = initial.members.map(row => row.label).reverse();
  async function edit() {
    await opener.click();
    await expect(automatic).toBeChecked();
    await expect(dialog.getByRole("radio")).toHaveText(["Automatic", "Expiring first", "Round robin", "Primary & reserve"]);
    await expect(expiry).toBeDisabled();
    await expect(expiry).toHaveAccessibleDescription("");
    await expect(dialog.locator(".pool-routing-strategy > p")).toHaveCount(0);
    await expect(dialog.getByRole("spinbutton")).toHaveCount(2 * initial.members.length);
    for (const { label, max_concurrency, requests_per_minute } of initial.members) {
      for (const [field, value] of [["Concurrent requests", max_concurrency], ["Requests per minute", requests_per_minute]]) {
        const input = dialog.getByRole("spinbutton", { name: `${field}: ${label}`, exact: true });
        await expect(input).toBeEnabled();
        await expect(input).toHaveValue(value === 0 ? "" : String(value));
      }
    }
    await expect(dialog.getByRole("switch")).toHaveCount(0);
    await expect(dialog.getByRole("list", { name: "Members", exact: true }).getByRole("listitem")).toHaveCount(initial.members.length);
    await expect(dialog.locator(".pool-routing-handle, .pool-routing-order-actions")).toHaveCount(0);
    await expect(save).toBeDisabled();
    await expect(rank).toBeHidden();
    await automatic.press("ArrowDown");
    await expect(roundRobin).toBeFocused();
    await expect(roundRobin).toBeChecked();
    await roundRobin.press("ArrowUp");
    await expect(automatic).toBeFocused();
    await expect(save).toBeDisabled();
    await automatic.press("End");
    await expect(failover).toBeChecked();
    await expect(failover).toBeFocused();
    await dialog.getByRole("button", { name: `Move ${initial.members[0].label} down`, exact: true }).press("Enter");
    await expect(rank.locator(".pool-routing-name strong")).toHaveText(labels);
  }

  await edit();
  await owner.keyboard.press("Escape");
  await expect(opener).toBeFocused();
  expect(await read()).toEqual(initial);
  await edit();
  const commands = [];
  const track = async route => {
    if (route.request().method() !== "POST") return route.continue();
    commands.push(route.request().postDataJSON());
    if (commands.length !== 1) return route.continue();
    const committed = await route.fetch();
    expect(committed.status()).toBe(200);
    expect((await committed.json()).data).toEqual({ applied: true, operation_id: commands[0].operation_id });
    await committed.dispose();
    await route.abort("failed");
  };
  await owner.route(path, track);
  try {
    await save.click();
    await expect(dialog.getByRole("alert")).toHaveText(/Could not confirm the change/);
    await expect(automatic).toBeDisabled();
    await dialog.getByRole("button", { name: "Retry", exact: true }).click();
    await expect(dialog).toBeHidden();
  } finally {
    await owner.unroute(path, track);
  }
  expect(commands).toHaveLength(2);
  expect(commands[1]).toEqual(commands[0]);
  expect(commands[0]).toMatchObject({ mode: "failover", member_order: desired, expected_revision: initial.revision });
  expect(commands[0]).not.toHaveProperty("limits");
  const current = await read();
  expect(current.mode).toBe("failover");
  expect(current.members.map(row => row.source_id)).toEqual(desired);
  expect((await postOwner(path, commands[0])).status()).toBe(200);
  const stale = await postOwner(path, draft);
  expect(stale.status()).toBe(409);
  expect((await stale.json()).error.code).toBe("pool_rotation_changed");
  expect(await list()).toEqual(catalog);
  await expect(toolbar.getByText("Primary & reserve", { exact: true })).toHaveCount(0);
  await expect(opener).toBeFocused();
  await owner.reload();
  const currentOrder = () => owner.locator(".live-pool-card").evaluateAll(rows => rows.map(row => row.dataset.sourceId));
  await expect.poll(currentOrder).toEqual(desired);

  async function confirmMode() {
    const confirmation = owner.waitForResponse(response => response.url() === path && response.request().method() === "POST");
    await save.click();
    const saved = await confirmation;
    expect(saved.status(), saved.ok() ? "Save rotation change" : (await saved.json()).error.code).toBe(200);
    await expect(dialog).toBeHidden();
  }

  await opener.click();
  await expect(failover).toBeChecked();
  await failover.press("ArrowLeft");
  await expect(roundRobin).toBeChecked();
  await expect(roundRobin).toBeFocused();
  await dialog.getByRole("button", { name: `Move ${labels[0]} down`, exact: true }).press("Enter");
  const originalOrder = [...desired].reverse();
  await confirmMode();
  const cycle = await read();
  expect(cycle.mode).toBe("round_robin");
  expect(cycle.members.map(row => row.source_id)).toEqual(originalOrder);
  await expect(toolbar.getByText("Round robin", { exact: true })).toHaveCount(0);
  await expect.poll(currentOrder).toEqual(originalOrder);
  expect(await list()).toEqual(catalog);

  if (process.env.RELAY_TEST_CATALOG_CAPTURE) {
    const viewport = owner.viewportSize();
    const shell = owner.locator(".hosted-entry");
    const original = await shell.getAttribute("data-theme");
    const preference = await owner.evaluate(() => localStorage.getItem("relay-hosted-theme"));
    await owner.emulateMedia({ reducedMotion: "reduce" });
    const theme = async name => {
      if (await shell.getAttribute("data-theme") !== name) await owner.locator("[data-theme-toggle]").click();
      await expect(shell).toHaveAttribute("data-theme", name);
    };
    for (const [width, palette] of [[1024, "light"], [320, "dark"]]) {
      await owner.setViewportSize({ width, height: 700 });
      await theme(palette);
      await opener.click();
      await expect(roundRobin).toBeChecked();
      await expect(rank.locator(".pool-routing-name strong")).toHaveText(initial.members.map(row => row.label));
      const dimensions = await dialog.evaluate(node => {
        const rect = node.getBoundingClientRect();
        const clipped = rect.left < 0 || rect.right > innerWidth || rect.top < 0 || rect.bottom > innerHeight ||
          node.scrollWidth > node.clientWidth;
        const controls = [...node.querySelectorAll('[role="radio"], .pool-routing-order-actions button')].flatMap(button => {
          const box = button.getBoundingClientRect();
          const height = innerWidth > 540 && button.matches('[role="radio"]') ? 38 : 44;
          return box.width >= 44 && box.height >= height && box.left >= rect.left && box.right <= rect.right
            ? [] : [{ label: button.getAttribute("aria-label") ?? button.textContent, box: box.toJSON() }];
        });
        return { dialog: clipped ? rect.toJSON() : null, controls };
      });
      await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `live-rotation-${width}-${palette}.png`) });
      expect(dimensions, `Rotation layout at ${width}px`).toEqual({ dialog: null, controls: [] });
      await owner.keyboard.press("Escape");
      await expect(opener).toBeFocused();
    }
    if (viewport) await owner.setViewportSize(viewport);
    await theme(original);
    await owner.evaluate(value => {
      if (value === null) localStorage.removeItem("relay-hosted-theme");
      else localStorage.setItem("relay-hosted-theme", value);
    }, preference);
    await owner.emulateMedia({ reducedMotion: null });
  }
  await opener.click();
  await expect(roundRobin).toBeChecked();
  await automatic.click();
  await confirmMode();
  const restored = await read();
  expect(restored.mode).toBe("automatic");
  expect(restored.members.map(row => row.source_id)).toEqual(originalOrder);
  expect(await list()).toEqual(catalog);
  await poolModelsTab(owner).click();
}
