import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function checkInterfaceFont(elements: Locator, expect: typeof playwrightExpect) {
  await expect(elements.first()).toBeAttached();
  const result = await elements.evaluateAll(async nodes => {
    await document.fonts.ready;
    const faces = [...document.fonts].filter(face => face.family.replaceAll('"', "") === "Golos Text");
    return {
      faces: faces.map(face => [face.status, face.weight]),
      families: [...new Set(nodes.map(node => getComputedStyle(node).fontFamily.split(",")[0]?.replaceAll('"', "")))],
    };
  });
  // A computed family alone also passes when the asset failed and a fallback rendered.
  expect(result).toEqual({ faces: [["loaded", "400 900"]], families: ["Golos Text"] });
}
