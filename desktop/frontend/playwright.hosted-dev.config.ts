import { defineConfig } from "@playwright/test";
import desktopConfig from "./playwright.config";

export default defineConfig({
  ...desktopConfig,
  testMatch: "**/operations/hosted-network.spec.ts",
  workers: 1,
  use: { ...desktopConfig.use, baseURL: "http://127.0.0.1:4177" },
  webServer: {
    command: "bun x --no-install vite --host 127.0.0.1 --port 4177 --strictPort",
    url: "http://127.0.0.1:4177",
    reuseExistingServer: false,
  },
});
