import type { Page } from "../support/bun-playwright";
import type { MockOptions } from "./tauri-mock/options";
import { initializeTauriMock } from "./tauri-mock/runtime";

export type { MockOptions } from "./tauri-mock/options";

export async function emitTauriEvent(page: Page, event: string, payload: unknown) {
  await page.evaluate(([name, value]) => {
    (window as unknown as { __TAURI_TEST_EMIT__: (event: string, payload: unknown) => void }).__TAURI_TEST_EMIT__(name, value);
  }, [event, payload] as const);
}

export async function installTauriMock(page: Page, options: MockOptions = {}) {
  await page.addInitScript(initializeTauriMock, options);
}

export async function failProxyPoolReads(page: Page) {
  const holdEvent = "relay-test-hold-proxy-storage";
  const restoreEvent = "relay-test-restore-proxy-storage";
  await page.evaluate(({ holdEvent, restoreEvent }) => {
    type Invoke = (command: string, ...args: unknown[]) => Promise<unknown>;
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: Invoke } }).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    let state: "failed" | "held" | "available" = "failed";
    const restored = new Promise<void>((resolve) => {
      window.addEventListener(restoreEvent, () => { state = "available"; resolve(); }, { once: true });
    });
    window.addEventListener(holdEvent, () => { state = "held"; }, { once: true });
    host.invoke = async (command, ...args) => {
      const result = await invoke(command, ...args);
      if (command === "get_local_proxy_pool") {
        if (state === "failed") throw new Error("Synthetic proxy storage read failure");
        if (state === "held") await restored;
      }
      return result;
    };
  }, { holdEvent, restoreEvent });
  const dispatch = (name: string) => page.evaluate((event) => { window.dispatchEvent(new Event(event)); }, name);
  return { hold: () => dispatch(holdEvent), restore: () => dispatch(restoreEvent) };
}
