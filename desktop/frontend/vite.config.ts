import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { localePacks } from "./build/localePacks.mjs";
import { reactBindings } from "./build/reactBindings.ts";
import { relayFonts } from "./build/relayFonts.mjs";
import { startupChunks } from "./build/startupChunks.ts";
import { minifyStartup } from "./build/minifyStartup.mjs";
import { stableOutput } from "./build/stableOutput.mjs";

export default defineConfig({
  plugins: [react(), reactBindings(), relayFonts(), localePacks(), startupChunks(), minifyStartup(), stableOutput()],
  resolve: { dedupe: ["react"], tsconfigPaths: true },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    manifest: true,
    target: "es2020",
    // The WebView styles already use :is() and :where(). Avoid duplicating
    // selectors with the legacy :-webkit-any() prefix in every CSS chunk.
    cssTarget: ["chrome88", "safari14"],
    // Spend a little more build time to reduce shipped JavaScript without
    // changing lazy-entry boundaries or the supported WebView target.
    minify: "terser",
    terserOptions: { compress: { passes: 4, inline: 1, join_vars: false } },
    // import() already starts the target chunk. Only preload its dependencies.
    modulePreload: {
      resolveDependencies: (url, dependencies, context) =>
        context.hostType === "js" ? dependencies.filter(file => file !== url) : dependencies,
    },
    // The following bundle gate reports gzip sizes once, using its exact limits.
    reportCompressedSize: false,
    outDir: "dist",
    emptyOutDir: true,
    rolldownOptions: {
      output: {
        // Keep entry/page names for startup and navigation diagnostics.
        // Shorten repeated dependency paths in imports and preload lists.
        chunkFileNames: chunk => chunk.isDynamicEntry || ["markdown", "connection-flows"].includes(chunk.name)
          ? "assets/[name]-[hash].js" : "assets/[hash].js",
        assetFileNames: asset => asset.names[0]?.endsWith(".css") ? "assets/[hash].css" : "assets/[name]-[hash][extname]",
        // Native output optimization complements Terser; neither the WebView
        // target nor lazy page/language boundaries change.
        minify: true,
        // Keep pages and language resources independently lazy.
        codeSplitting: {
          groups: [
            { name: "react-runtime", test: /node_modules[\\/](?:react|react-dom|scheduler)[\\/]/, priority: 40 },
            // Keep the sidebar's notices, setup and update prompts lazy, but
            // share their dialog dependencies and preload table in one file.
            { name: "sidebar", test: /[\\/]shell[\\/](SidebarSetup|SidebarNotices|UpdateDialog)\.tsx$/, priority: 11 },
            // Descriptions always need this reader. Share their lazy chunk with
            // Help's Markdown renderer instead of shipping a tiny extra entry.
            { name: "markdown", test: /features[\\/]relay[\\/]components[\\/](?:MarkdownDescription\.tsx|ReadOnlyMarkdown\.ts)$/, priority: 10 },
          ],
        },
      },
    },
  },
});
