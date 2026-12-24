import { expect, test } from "@playwright/test";
import { hold } from "../support/hold";

test("the Hosted inbox delays its loading hint and can retry a failed read", async ({ page }, info) => {
  const id = "01234567-89ab-4cde-8abc-0123456789ab";
  const envelope = (data: object) => ({ meta: { api_version: "1", request_id: id }, data });
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/account", route => route.fulfill({ json: envelope({
    workspace_id: id, csrf_token: "a".repeat(64), wallet: { currency: "USD", precision: 6, available_micro_usd: "0",
      reserved_micro_usd: "0", inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
  }) }));
  await page.route("**/api/hosted/v1/keys", route => route.fulfill({ json: envelope({ keys: [], next_before: null }) }));
  const read = hold();
  let failing = true;
  await page.route("**/api/hosted/v1/notifications", async route => {
    if (!failing) return route.fulfill({ json: envelope({ items: [] }) });
    await read.wait;
    await route.fulfill({ status: 503, json: {} });
  });
  const bell = page.getByRole("button", { name: "Уведомления", exact: true });
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  const empty = panel.getByText("Уведомлений пока нет", { exact: true });
  const status = panel.getByRole("status");
  try {
    await page.goto("/app/keys");
    await expect(bell).toBeVisible();
    const time = await page.evaluate(() => Date.now());
    await page.clock.install({ time });
    await page.clock.pauseAt(time + 1000);
    await bell.press("Enter");
    await expect(panel).toBeVisible();
    await expect(status).toHaveCount(0);
    await expect(empty).toHaveCount(0);
    await page.clock.runFor(400);
    await expect(status).toHaveText("Загрузка…");
    await expect(empty).toHaveCount(0);
  } finally { read.release(); }
  await expect(panel.getByRole("alert")).toHaveText("Не удалось обновить уведомления.");
  await panel.screenshot({ path: info.outputPath("hosted-inbox-error.png"), animations: "disabled" });

  failing = false;
  await panel.getByRole("button", { name: "Повторить", exact: true }).press("Enter");
  await expect(empty).toBeVisible();
  await expect(status).toHaveCount(0);
  await expect(panel.getByRole("alert")).toHaveCount(0);
});
