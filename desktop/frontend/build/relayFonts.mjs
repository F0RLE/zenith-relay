import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

// Keep one source for the font and its license. Hosted serves the public URL;
// Vite resolves it to a local file for dev and bundles it into the offline app.
export function relayFonts() {
  const fonts = resolve(import.meta.dirname, "../../../hosted/web/public/fonts");
  const license = resolve(fonts, "OFL-GolosText.txt");
  return {
    name: "relay-fonts",
    config: () => ({ resolve: { alias: {
      "/fonts/GolosText-variable.ttf": resolve(fonts, "GolosText-variable.ttf"),
    } } }),
    async generateBundle() {
      this.addWatchFile(license);
      this.emitFile({ type: "asset", fileName: "fonts/OFL-GolosText.txt", source: await readFile(license) });
    },
  };
}
