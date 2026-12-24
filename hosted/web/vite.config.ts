import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig(({ mode }) => ({
  plugins: [react()],
  resolve: { dedupe: ["react"], tsconfigPaths: true },
  // Keep each browser test on one stable module graph.
  server: mode === "e2e" ? { hmr: false, watch: null } : {},
  build: { target: "es2022", manifest: true },
}));
