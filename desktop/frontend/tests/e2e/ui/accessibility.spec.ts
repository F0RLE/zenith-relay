import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";

for (const theme of ["light", "dark"] as const) {
  test(`borderless controls retain visible keyboard focus ${theme}`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", theme, populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await page.mouse.move(0, 0);
    const signIn = page.getByRole("button", { name: "Sign in", exact: true }).first();
    const background = await signIn.evaluate((element) => getComputedStyle(element).backgroundColor);
    await page.keyboard.press("Tab");
    await signIn.focus();
    await expect(signIn).toBeFocused();
    await expect.poll(() => signIn.evaluate((element) => getComputedStyle(element).backgroundColor))
      .not.toBe(background);
    expect(await signIn.evaluate((element) => getComputedStyle(element).outlineStyle)).toBe("solid");
    expect(await signIn.evaluate((element) => getComputedStyle(element).outlineWidth)).toBe("2px");

    const tabs = page.locator(".relay-tabs");
    const inactiveTab = tabs.getByRole("tab", { name: "Sources", exact: true });
    const tabBackground = await inactiveTab.evaluate((element) => getComputedStyle(element).backgroundColor);
    await inactiveTab.focus();
    await expect(inactiveTab).toBeFocused();
    await expect.poll(() => inactiveTab.evaluate((element) => getComputedStyle(element).backgroundColor))
      .not.toBe(tabBackground);
    await expect(inactiveTab).toHaveAttribute("aria-selected", "false");

    await page.getByRole("button", { name: "Access", exact: true }).click();
    await page.getByRole("button", { name: "Port and network", exact: true }).click();
    const networkSwitch = page.getByRole("checkbox", { name: "Allow local network access", exact: true });
    await expect(networkSwitch).toBeEnabled();
    await page.keyboard.press("Tab");
    await networkSwitch.focus();
    await expect(networkSwitch).toHaveCSS("outline-style", "solid");
    await expect(networkSwitch).toHaveCSS("outline-width", "2px");
    await expect(networkSwitch).toHaveCSS("outline-offset", "2px");
    await expect(networkSwitch).not.toBeChecked();

    const port = page.locator("#gateway-api-port");
    await port.focus();
    await expect(port).toHaveCSS("outline-style", "solid");
    await expect(port).toHaveCSS("outline-width", "2px");
    await port.click();
    await port.press("ArrowLeft");
    await expect(port).toBeFocused();
    await expect(port).toHaveCSS("outline-style", "none");
    await page.keyboard.press("Escape");

    const modePicker = page.locator(".mode-picker-trigger");
    await modePicker.click();
    await expect(modePicker).toHaveCSS("outline-style", "none");
    await page.keyboard.press("Escape");
  });
}

test("interactive controls have names and dialogs trap focus", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  expect(await page.evaluate(() => [...document.querySelectorAll<HTMLElement>("button")].filter((button) => !button.innerText.trim() && !button.getAttribute("aria-label") && !button.getAttribute("title")).length)).toBe(0);
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("button", { name: "Sign in" }).first().click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog).toBeFocused();
  await expect(dialog).toHaveCSS("box-shadow", "none");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await page.keyboard.press("Shift+Tab");
  await expect(dialog.getByRole("button", { name: "Sign-in details", exact: true })).toBeFocused();
  await expect(dialog).toHaveCSS("box-shadow", "none");
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Sign-in methods", exact: true })).toBeFocused();
  await expect(page.getByRole("tooltip")).toBeVisible();
  await expect(page.getByRole("tooltip")).not.toHaveCSS("box-shadow", "none");
  // Passive tooltips must not require a second Escape to close a dialog.
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await expect(dialog).toBeHidden();
});

for (const [locale, connections, signIn, title, expectedParagraph] of [
  ["ru", "Подключения", "Войти", "Способы входа", /вход через Excel или Codex в тот же\s+аккаунт/],
  ["en", "Connections", "Sign in", "Sign-in methods", /choose Excel or Codex and sign in to the same account/],
  ["zh-CN", "连接", "登录", "登录方式说明", /选择 Excel 或 Codex，登录同一账号/],
] as const) {
  test(`sign-in help shows the three methods in ${locale}`, async ({ page }, testInfo) => {
    await installTauriMock(page, { mode: "local", locale, theme: "dark", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: connections, exact: true }).click();
    await page.getByRole("button", { name: signIn, exact: true }).first().click();
    const dialogs = page.getByRole("dialog");
    const trigger = dialogs.getByRole("button", { name: title, exact: true });
    await trigger.click();
    const help = page.getByRole("dialog", { name: title, exact: true });
    await expect(dialogs).toHaveCount(2);
    await expect(help).toBeFocused();
    await expect(help).toHaveCSS("box-shadow", "none");
    await expect(help.getByRole("listitem").locator("strong")).toHaveText(["SIWC", "Excel", "Codex"]);
    await expect(help.locator("article > p")).toHaveText(expectedParagraph);
    await help.screenshot({ path: testInfo.outputPath("sign-in-methods.png") });
    await page.keyboard.press("Escape");
    await expect(dialogs).toHaveCount(1);
    await expect(trigger).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(dialogs).toHaveCount(0);
  });
}
