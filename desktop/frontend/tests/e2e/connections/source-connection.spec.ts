import { expect, test, type Page } from "../../support/bun-playwright";
import type { SourceConnectionDiagnostics } from "@/features/relay/api/types";
import { installTauriMock } from "../tauri-mock";

const diagnostics: SourceConnectionDiagnostics = {
  wireApi: "responses",
  http: { status: "responded", elapsedMs: 12, httpStatus: 200, httpVersion: "HTTP/2.0", websocketUpgraded: null },
  websocket: { status: "responded", elapsedMs: 18, httpStatus: 101, httpVersion: null, websocketUpgraded: true },
};

async function installConnectionCheck(page: Page, result: SourceConnectionDiagnostics, delayed = false) {
  await page.evaluate(({ result, delayed }) => {
    const mock = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }>;
      finishConnectionCheck?: () => void;
    };
    const original = mock.__TAURI_INTERNALS__.invoke.bind(mock.__TAURI_INTERNALS__);
    mock.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command !== "check_local_source_connection") return original(command, args, options);
      mock.__TAURI_TEST_INVOKES__.push({ command, args });
      if (delayed) await new Promise<void>((resolve) => { mock.finishConnectionCheck = resolve; });
      return result;
    };
  }, { result, delayed });
}

async function openSource(page: Page) {
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  const source = page.locator(".source-card").first();
  await source.locator(".account-row-menu summary").click();
  await source.getByRole("menuitem", { name: "Edit", exact: true }).click();
  return page.getByRole("dialog", { name: "Edit source", exact: true });
}

test("source connection check reports real transport observations without saving settings", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await installConnectionCheck(page, diagnostics);
  const dialog = await openSource(page);
  await dialog.getByRole("button", { name: "Check connection", exact: true }).click();
  const result = dialog.locator(".source-sheet-result");
  await expect(result.getByRole("status").locator("div")).toHaveText(["HTTP: Server responded", "WebSocket: Connected"]);
  await result.locator("summary").press("Enter");
  await expect(result.locator("dd")).toHaveText(["HTTP 200 12 ms", "HTTP 101 18 ms"]);
  const calls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }>;
  }).__TAURI_TEST_INVOKES__);
  expect(calls.filter(({ command }) => command === "check_local_source_connection")).toHaveLength(1);
  expect(calls.some(({ command }) => command === "update_local_source")).toBe(false);
  const address = dialog.getByLabel("API address", { exact: true });
  await address.fill("https://different.example/v1");
  await expect(dialog.getByRole("button", { name: "Check connection", exact: true })).toBeDisabled();
  await expect(result).toHaveCount(0);
});

test("an old connection result cannot describe a new draft", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await installConnectionCheck(page, diagnostics, true);
  const dialog = await openSource(page);
  await dialog.getByRole("button", { name: "Check connection", exact: true }).click();
  await expect.poll(() => page.evaluate(() => Boolean((window as unknown as { finishConnectionCheck?: unknown }).finishConnectionCheck))).toBe(true);
  await dialog.getByLabel("API address", { exact: true }).fill("https://new-draft.example/v1");
  await page.evaluate(() => (window as unknown as { finishConnectionCheck: () => void }).finishConnectionCheck());
  await expect(dialog.getByRole("button", { name: "Check connection", exact: true })).toBeDisabled();
  await expect(dialog.locator(".source-sheet-result")).toHaveCount(0);
});

test("switching sections cannot submit an invalid connection or cancel a save in flight", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, sourceUpdateDelayMs: 800 });
  await page.goto("/");
  const dialog = await openSource(page);
  const address = dialog.getByLabel("API address", { exact: true });
  const original = await address.inputValue();
  await address.fill("invalid address");
  await dialog.getByRole("tab", { name: "Generation" }).click();
  const save = dialog.getByRole("button", { name: "Save", exact: true });
  await expect(save).toBeDisabled();
  await dialog.getByRole("tab", { name: "General" }).click();
  await address.fill(original);
  await save.click();
  await expect(dialog.getByRole("button", { name: "Cancel", exact: true })).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();
  await expect(dialog).toBeHidden();
});

test("failed key replacement still refreshes committed source edits", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.evaluate(() => {
    const mock = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }>;
    };
    const original = mock.__TAURI_INTERNALS__.invoke.bind(mock.__TAURI_INTERNALS__);
    mock.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command !== "rotate_local_source_key") return original(command, args, options);
      mock.__TAURI_TEST_INVOKES__.push({ command, args });
      throw { code: "storage", message: "Synthetic credential storage failure" };
    };
  });
  const dialog = await openSource(page);
  const savedName = "Source saved before key failure";
  await dialog.getByLabel("Name", { exact: true }).fill(savedName);
  await dialog.getByLabel("New API key", { exact: true }).fill("synthetic-replacement-key");
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  const error = page.getByRole("dialog", { name: "Error details" });
  await expect(error).toBeVisible();
  await expect(error.locator(".global-feedback-dialog-summary")).toContainText("Source settings saved. Key replacement not confirmed.");
  await expect(error).not.toContainText("synthetic-replacement-key");
  await error.locator("footer").getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog.getByRole("heading", { name: savedName, exact: true })).toBeVisible();
  await expect(dialog.getByLabel("New API key", { exact: true })).toHaveValue("synthetic-replacement-key");
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(page.locator(".source-card").filter({ hasText: savedName })).toHaveCount(1);
});

test("a regular HTTP reply is not a WebSocket connection", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await installConnectionCheck(page, {
    ...diagnostics, websocket: { ...diagnostics.websocket!, httpStatus: 200, websocketUpgraded: false },
  });
  const dialog = await openSource(page);
  await dialog.getByRole("button", { name: "Check connection", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("The server did not switch protocols");
  await expect(dialog.getByRole("alert")).not.toContainText("WebSocket: Connected");
});

for (const theme of ["light", "dark"] as const) {
  test(`failed WebSocket remains separate from HTTP and fits ${theme} mobile`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installTauriMock(page, { mode: "local", locale: "en", theme, populated: true });
    await page.goto("/");
    await installConnectionCheck(page, {
      ...diagnostics,
      websocket: { ...diagnostics.websocket!, httpStatus: 403, websocketUpgraded: false },
    });
    const dialog = await openSource(page);
    await dialog.getByRole("button", { name: "Check connection", exact: true }).click();
    const result = dialog.locator(".source-sheet-result");
    await expect(result.getByRole("alert")).toContainText("HTTP: Server responded");
    await expect(result.getByRole("alert")).toContainText("WebSocket: API access denied");
    await expect(result.getByRole("alert")).not.toContainText("403");
    await result.locator("summary").click();
    await expect(result.locator("dd")).toHaveText(["HTTP 200 12 ms", "HTTP 403 18 ms"]);
    expect(await dialog.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("source-connection.png"), fullPage: true });
  });
}
