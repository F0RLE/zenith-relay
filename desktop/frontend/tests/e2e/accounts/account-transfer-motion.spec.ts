import { checkTransferMotion } from "@shared/test-fixtures/accountActions";
import { expect, test } from "../../support/bun-playwright";
import { exportOptions, openAccountImport, openAllAccountsExport } from "../account-selection";
import { installTauriMock } from "../tauri-mock";

for (const reducedMotion of ["no-preference", "reduce"] as const) {
  test(`account transfers expand and collapse without moving actions abruptly: ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion });
    await page.setViewportSize({ width: 390, height: 960 });
    await installTauriMock(page, {
      exportProtection: false, populated: true, locale: "en", mode: "local", accountRouteKinds: ["codex", "excel_bps", "siwc"],
      accountRoutesGrouped: true, importBundleProxy: true, importDescription: "## Example",
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await openAllAccountsExport(page);
    const exp = page.getByRole("dialog", { name: "Export accounts" });
    const method = exp.getByRole("checkbox", { name: "Codex", exact: true });
    await checkTransferMotion(method, expect);
    await checkTransferMotion(method, expect);
    await exportOptions(exp).click();
    const description = exp.locator("summary").filter({ hasText: "Package description" });
    // Wait for the whole description row, not just the first frame of Advanced.
    await expect.poll(() => description.evaluate(row =>
      row.closest(".account-export-workspace > details")!.getBoundingClientRect().bottom
        - row.getBoundingClientRect().bottom)).toBe(0);
    const moving = await description.evaluate(row =>
      parseFloat(getComputedStyle(row.parentElement!, "::details-content").transitionDuration) > 0);
    expect(moving).toBe(reducedMotion === "no-preference");
    const all = exp.getByRole("checkbox", { name: "Select all connections" });
    await checkTransferMotion(all, expect);
    await expect(exportOptions(exp)).toBeHidden();
    await checkTransferMotion(all, expect);
    const notes = exp.getByRole("checkbox", { name: "Include notes" });
    await expect(notes).toHaveAccessibleDescription(/Includes saved email/);
    await checkTransferMotion(notes, expect);
    await checkTransferMotion(notes, expect);
    const protect = exp.getByRole("checkbox", { name: "Protect file with a password" });
    const password = exp.getByLabel("File password (at least 12 characters)");
    await checkTransferMotion(protect, expect);
    await password.fill("synthetic test password");
    await checkTransferMotion(protect, expect);
    await expect(password).toBeHidden();
    await protect.press("Tab");
    await expect(description).toBeFocused();
    await protect.press("Space");
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expect(protect).toHaveAccessibleDescription(/Share the password separately/);
    await page.keyboard.press("Tab");
    await expect(password).toBeFocused();
    await expect(password).toHaveValue("");
    await page.keyboard.press("Escape");

    const imp = await openAccountImport(page, "files");
    const proxy = imp.getByRole("checkbox", { name: "Import proxies with accounts" });
    await checkTransferMotion(proxy, expect);
    await expect(imp.getByText(/Proxy: http:/)).toBeVisible();
    await checkTransferMotion(proxy, expect);
    await expect(imp.getByText(/Proxy: http:/)).toHaveCount(0);
    const options = imp.getByRole("button", { name: "Options", exact: true });
    await checkTransferMotion(options, expect);
    await checkTransferMotion(options, expect);
    await expect(options).toHaveAttribute("aria-expanded", "false");
  });
}
