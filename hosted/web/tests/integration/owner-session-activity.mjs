import { expect } from "@playwright/test";
import { join } from "node:path";

export async function checkOwnerSessionActivity(page, origin, shots) {
  const meta = { api_version: "1", request_id: "50c72c1a-6343-4f7e-b8ef-3d5a6e812aac" };
  const api = origin + "/api/hosted/v1/";
  const activity = api + "auth/admin/activity";
  const usage = "/admin/usage?hours=24";
  const login = origin + "/admin/login?" + new URLSearchParams({ return: usage });
  const csrf = "1".repeat(64);
  const minute = 60_000;
  let now = 0, idle = 20 * minute, absolute = 8 * 60 * minute;
  let activityPosts = 0, sessionReads = 0, failActivity = false;
  const html = await (await page.request.get(origin)).text();
  await page.route(origin + usage, route => route.fulfill({ contentType: "text/html", body: html }));
  await page.route(api + "public/config", route => route.fulfill({
    json: { meta, data: { display_name: "Relay Hosted", login_methods: [], registration_open: false, studio_enabled: false } },
  }));
  // Background reads belong to the same synthetic session, not to the
  // unauthenticated bootstrap server. They must not extend its idle cutoff.
  await page.route(api + "admin/inbox", route => route.fulfill({ json: { meta, data: { items: [] } } }));
  await page.route(api + "admin/usage/updates", route => route.fulfill({ status: 204 }));
  await page.route(api + "admin/usage/requests?hours=24", route => route.fulfill({
    json: { meta, data: { version: 1, errors: false, items: [], next_before: null,
      from_ms: 1_800_000_000_000 - 24 * 60 * minute, to_ms: 1_800_000_000_000, as_of_ms: 1_800_000_000_000 } },
  }));
  const expired = () => now >= Math.min(idle, absolute);
  const session_window = () => ({ idle_remaining_ms: idle - now, absolute_remaining_ms: absolute - now });
  const denied = { status: 401, json: { error: { code: "admin_unauthorized" } } };
  await page.route(api + "admin/overview", route => {
    sessionReads++;
    return route.fulfill(expired() ? denied : {
      json: { meta, data: { service_mode: "setup", csrf_token: csrf, connection_methods: [], session_window: session_window() } },
    });
  });
  await page.route(activity, async route => {
    activityPosts++;
    expect(route.request().method()).toBe("POST");
    const headers = await route.request().allHeaders();
    expect(headers.origin).toBe(origin);
    expect(headers["x-relay-csrf"]).toBe(csrf);
    if (expired()) return route.fulfill(denied);
    if (failActivity) return route.fulfill({ status: 503, json: { error: { code: "admin_unavailable" } } });
    idle = now + 20 * minute;
    return route.fulfill({ json: { meta, data: { session_window: session_window() } } });
  });

  await page.clock.install();
  async function pass(ms) {
    now += ms;
    await page.clock.fastForward(ms);
  }
  async function interact(action, expectedPosts) {
    const [response] = await Promise.all([page.waitForResponse(activity), action()]);
    expect(response.status()).toBe(200);
    expect(await response.finished()).toBeNull();
    expect(activityPosts).toBe(expectedPosts);
  }
  const main = page.locator("#hosted-content");
  const notice = page.locator(".owner-session-notice");
  const stay = notice.getByRole("button", { name: "Stay signed in" });
  await page.goto(origin + usage);
  await expect(main.getByText("No requests found", { exact: true })).toBeVisible();
  await page.evaluate(async () => {
    document.dispatchEvent(new PointerEvent("pointerdown"));
    window.dispatchEvent(new Event("focus"));
    await fetch("/api/hosted/v1/admin/overview");
  });
  await pass(3 * minute);
  expect(activityPosts).toBe(0);
  expect(sessionReads).toBe(2);
  await expect(notice).toHaveCount(0);

  await interact(() => main.getByRole("combobox", { name: "Issues", exact: true }).click(), 1);
  const input = main.locator('input[name="request"]');
  await input.press("A");
  expect(activityPosts).toBe(1);
  await pass(minute + 1000);
  await interact(() => page.mouse.wheel(0, 200), 2);
  await pass(minute + 1000);
  await interact(() => input.press("B"), 3);

  await pass(18 * minute + 1000);
  await expect(stay).toBeVisible();
  if (shots) await page.screenshot({ path: join(shots, "owner-idle-desktop.png"), animations: "disabled" });
  await page.setViewportSize({ width: 320, height: 740 });
  await expect(stay).toBeInViewport({ ratio: 1 });
  const box = await notice.boundingBox();
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(320);
  expect(activityPosts).toBe(3);
  if (shots) await page.screenshot({ path: join(shots, "owner-idle-320.png"), animations: "disabled" });
  await stay.evaluate(button => button.click());
  await pass(1000);
  await expect(stay).toBeVisible();
  expect(activityPosts).toBe(3);

  failActivity = true;
  await stay.click();
  await expect(notice.locator('[aria-live="polite"]')).toHaveText("Couldn’t check your session.");
  await expect(page).toHaveURL(origin + usage);
  failActivity = false;
  await notice.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(notice).toHaveCount(0);
  expect(activityPosts).toBe(5);

  // Another tab pushed out the idle cutoff. A stale local timer only reads it.
  idle += 4 * minute;
  const beforeReads = sessionReads;
  await pass(18 * minute + 1000);
  await expect.poll(() => sessionReads).toBe(beforeReads + 1);
  await expect(notice).toHaveCount(0);
  expect(activityPosts).toBe(5);
  await pass(6 * minute + 1000);
  await expect(page).toHaveURL(login);

  // Activity immediately before the absolute limit cannot extend it.
  idle = now + 20 * minute;
  absolute = now + 25_000;
  await page.goto(origin + usage);
  await expect(main.getByText("No requests found", { exact: true })).toBeVisible();
  await interact(() => input.press("C"), 6);
  await expect(notice).toHaveCount(0);
  await pass(26_000);
  await expect(page).toHaveURL(login);
  expect(activityPosts).toBe(6);
}
