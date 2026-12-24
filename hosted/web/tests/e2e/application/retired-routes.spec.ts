import { expect, test } from "@playwright/test";

test("retired UI entry points resolve to the normal not-found page", async ({ page }) => {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: {
    meta: { api_version: "1", request_id: "a80ad6f8-4ffe-4e0d-8ae5-71daa4a2ff62" },
    data: { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
  } }));
  for (const path of ["/design", "/preview.html?page=overview"]) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Страница не найдена");
    await expect(page.locator(".relay-shell")).toHaveCount(0);
  }
});
