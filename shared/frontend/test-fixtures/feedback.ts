import type { Page, expect as playwrightExpect } from "@playwright/test";

export async function openFeedbackError(page: Page, expect: typeof playwrightExpect, label: string, title: string) {
  const status = page.locator(".global-feedback.error");
  await expect(status).toHaveCount(1);
  const button = status.getByRole("button", { name: label, exact: true });
  await expect(button).toHaveAttribute("aria-haspopup", "dialog");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await button.press("Enter");
  const dialog = page.getByRole("dialog", { name: title, exact: true });
  await expect(dialog).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(1);
  return dialog;
}
