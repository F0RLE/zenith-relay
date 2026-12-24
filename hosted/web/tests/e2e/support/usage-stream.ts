import type { Page } from "@playwright/test";

type StreamEvent = "open" | "usage" | "signed-out" | "busy";
declare global {
  interface Window {
    usageTestStream: {
      connected: (path: string) => boolean;
      emit: (path: string, event: StreamEvent) => void;
    };
  }
}

export async function usageStream(page: Page, scope: "owner" | "customer") {
  await page.addInitScript(() => {
    const streams = new Set<UsageSource>();
    class UsageSource extends EventTarget {
      static CLOSED = 2;
      readyState = 0;
      onopen?: () => void;
      onerror?: () => void;
      constructor(public path: string) { super(); streams.add(this); }
      close() { this.readyState = UsageSource.CLOSED; streams.delete(this); }
    }
    Object.defineProperty(window, "EventSource", { value: UsageSource });
    window.usageTestStream = {
      connected: path => [...streams].some(s => s.path === path),
      emit: (path, event) => {
        for (const stream of streams) {
          if (stream.path !== path) continue;
          if (event === "open") { stream.readyState = 1; stream.onopen?.(); }
          else if (event === "busy") { stream.close(); stream.onerror?.(); }
          else stream.dispatchEvent(new Event(event));
        }
      },
    };
  });
  const path = `/api/hosted/v1${scope === "owner" ? "/admin" : ""}/usage/updates`;
  return {
    emit: async (event: StreamEvent) => {
      await page.waitForFunction(path => window.usageTestStream.connected(path), path);
      await page.evaluate(({ path, event }) => window.usageTestStream.emit(path, event), { path, event });
    },
    connected: () => page.evaluate(path => window.usageTestStream.connected(path), path),
  };
}
