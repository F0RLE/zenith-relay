import { expect, test, type Page } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";

const title = "Start Zenith Relay with applications";

async function openSettings(page: Page, name = "Settings") {
  await page.goto("/");
  await page.getByRole("button", { name, exact: true }).click();
}

test("Windows remembers which desktop clients should start Relay", async ({ page }) => {
  await installTauriMock(page, { platform: "windows", locale: "en", theme: "light" });
  await openSettings(page);
  const toggle = page.getByRole("checkbox", { name: title });
  const clients = page.getByRole("group", { name: title });
  await expect(toggle).toBeEnabled();
  await expect(toggle).not.toBeChecked();
  await expect(clients).toHaveCount(0);
  await toggle.check();
  await expect(clients.locator("input:checked")).toHaveCount(3);
  await clients.locator("label").filter({ hasText: "OpenCode" }).locator("img").click();
  await expect(clients.getByLabel("OpenCode")).not.toBeChecked();
  await clients.getByLabel("Claude Desktop").uncheck();
  await expect(toggle).toBeEnabled();
  await expect(page.getByLabel("Launch applications after connecting")).toBeChecked();
  expect(await page.evaluate(() => {
    const calls = (window as unknown as { __TAURI_TEST_INVOKES__: { command: string; args: unknown }[] }).__TAURI_TEST_INVOKES__;
    return calls.filter((call) => call.command === "set_client_start").map((call) => call.args);
  })).toEqual([
    { applications: ["chatgpt", "claude-desktop", "opencode"], expected: [] },
    { applications: ["chatgpt", "claude-desktop"], expected: ["chatgpt", "claude-desktop", "opencode"] },
    { applications: ["chatgpt"], expected: ["chatgpt", "claude-desktop"] },
  ]);
  await openSettings(page);
  await expect(clients.getByLabel("Codex")).toBeChecked();
  await expect(clients.locator("input:checked")).toHaveCount(1);
  await toggle.uncheck();
  await expect(clients).toHaveCount(0);
  await toggle.check();
  await expect(clients.locator("input:checked")).toHaveCount(1);
  await clients.getByLabel("Codex").press("Space");
  await expect(toggle).not.toBeChecked();
  await expect(toggle).toBeFocused();
  await expect(clients).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => localStorage.getItem("mock.clientStart"))).toBe("[]");
});

test("Windows startup conflict reloads the actual selection instead of overwriting it", async ({ page }) => {
  await installTauriMock(page, { platform: "windows", locale: "en" });
  await openSettings(page);
  const toggle = page.getByRole("checkbox", { name: title });
  await expect(toggle).toBeEnabled();
  await page.evaluate(() => localStorage.setItem("mock.clientStart", '["opencode"]'));
  await toggle.click();
  const error = page.locator(".settings-client-start").getByRole("alert");
  await expect(error).toContainText("Could not confirm the startup change");
  await expect(toggle).not.toBeChecked();
  await expect(toggle).toBeDisabled();
  await page.locator(".settings-client-start").getByRole("button", { name: "Refresh" }).click();
  await expect(toggle).toBeChecked();
  await expect(page.getByRole("group", { name: title }).getByLabel("OpenCode")).toBeChecked();
  await expect(error).toHaveCount(0);
});

test("Russian Windows settings fit the small dark window with expanded client choices", async ({ page }, info) => {
  await page.setViewportSize({ width: 840, height: 560 });
  await installTauriMock(page, { platform: "windows", locale: "ru", theme: "dark" });
  await openSettings(page, "Настройки");
  await page.getByLabel("Запускать Zenith Relay вместе с приложениями").check();
  const group = page.locator(".settings-client-start");
  await expect(group.locator("input:checked")).toHaveCount(4);
  await expect(group.locator("input:disabled")).toHaveCount(0);
  const choices = group.getByRole("group").locator("label");
  await expect(choices).toHaveCount(3);
  const logos = choices.locator("img");
  await expect(logos).toHaveCount(3);
  await logos.evaluateAll((images: HTMLImageElement[]) => Promise.all(images.map((image) => image.decode())));
  const fits = () => group.evaluate((node) => [node, ...node.querySelectorAll("label, div")].every(
    (element) => element.scrollWidth <= element.clientWidth + 1,
  ));
  const bounds = () => choices.evaluateAll((labels) => labels.map((label) => {
    const { x, y, bottom, height } = label.getBoundingClientRect();
    return { x, y, bottom, height };
  }));
  const row = await bounds();
  expect(row.every((box) => box.y === row[0]!.y && box.height >= 44)).toBe(true);
  expect(await fits()).toBe(true);
  await group.locator("..").screenshot({ path: info.outputPath("client-ru.png"), animations: "disabled" });
  await page.setViewportSize({ width: 540, height: 760 });
  const stack = await bounds();
  expect(stack.every((box, i) => box.x === stack[0]!.x && (!i || box.y > stack[i - 1]!.bottom))).toBe(true);
  expect(await fits()).toBe(true);
});

for (const platform of ["macos", "linux"] as const) {
  test(`${platform} does not expose or read Windows client startup`, async ({ page }) => {
    await installTauriMock(page, { platform, locale: "en" });
    await openSettings(page);
    await expect(page.getByLabel("Launch applications after connecting")).toBeVisible();
    await expect(page.getByLabel(title)).toHaveCount(0);
    expect(await page.evaluate(() => {
      const calls = (window as unknown as { __TAURI_TEST_INVOKES__: { command: string }[] }).__TAURI_TEST_INVOKES__;
      return calls.some(({ command }) => command.endsWith("_client_start"));
    })).toBe(false);
  });
}
