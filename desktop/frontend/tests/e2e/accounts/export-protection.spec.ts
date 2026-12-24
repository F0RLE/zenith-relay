import { expect, test, type Page } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { selectAllAccounts } from "../account-selection";

async function connections(page: Page) {
  await page.getByRole("button", { name: "Connections", exact: true }).click();
}

for (const unavailable of [false, true]) {
  test(`protected account export is the default, setting unavailable=${unavailable}`, async ({ page }) => {
    await installTauriMock(page, { populated: true, locale: "en", ...(unavailable ? { exportProtection: "unavailable" as const } : {}) });
    await page.goto("/");
    await connections(page);
    const controls = await selectAllAccounts(page);
    await controls.getByRole("button", { name: /^Export selected/ }).click();
    const dialog = page.getByRole("dialog", { name: "Export accounts" });
    const download = dialog.getByRole("button", { name: "Download .age" });
    await expect(download).toBeDisabled();
    await expect(dialog.getByRole("button", { name: /Copy|JSON/ })).toHaveCount(0);
    await dialog.getByLabel("File password (at least 12 characters)").fill("synthetic-file-password");
    await download.click();
    await expect(dialog).toHaveCount(0);
    await expect(page.getByText("Account export saved.", { exact: true })).toBeVisible();
  });
}

test("disabling protection needs confirmation and applies to the next export", async ({ page }) => {
  await installTauriMock(page, { populated: true, locale: "en" });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const protection = page.getByRole("checkbox", { name: "Require a password for exports" });
  await expect(protection).toBeChecked();
  await protection.click();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(protection).toBeChecked();
  await protection.click();
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect(protection).not.toBeChecked();
  await connections(page);
  const controls = await selectAllAccounts(page);
  await controls.getByRole("button", { name: /^Export selected/ }).click();
  await expect(page.getByRole("menuitem", { name: "Copy JSON" })).toBeEnabled();
});

test("protected proxy file is download-only and a failed import can be retried", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 1, locale: "en" });
  await page.goto("/");
  await connections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  await page.getByRole("button", { name: "Export all proxies" }).click();
  const download = page.getByRole("button", { name: "Download .age" });
  await expect(download).toBeDisabled();
  await expect(page.getByRole("dialog").getByRole("button", { name: "Copy" })).toHaveCount(0);
  await page.getByLabel("File password (at least 12 characters)").fill("synthetic-file-password");
  await download.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Import", exact: true }).click();
  await page.getByRole("button", { name: "Import from .txt.age" }).click();
  const password = page.getByLabel("File password", { exact: true });
  const choose = page.getByRole("button", { name: "Choose .age file" });
  await password.fill("synthetic-wrong-password");
  await choose.click();
  await expect(page.getByRole("dialog").getByRole("alert")).toContainText("Check the password");
  await password.fill("synthetic-file-password");
  await choose.click();
  await expect(page.getByRole("dialog")).toContainText("skipped 1 duplicate");
});
