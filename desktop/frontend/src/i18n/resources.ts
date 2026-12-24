import { resolveLanguage } from "./registry";
export { fallbackLanguage, supportedLanguages } from "./registry";
export const normalizeLanguage = resolveLanguage;
export type SupportedLanguage = string;
export type TranslationResource = { [key: string]: string | readonly string[] | TranslationResource };

/** Vite supplies lazy imports; the registry chooses the file, never the raw OS locale. */
export function createTranslationLoader(packs: Record<string, () => Promise<TranslationResource>>) {
  return async (language: SupportedLanguage) => packs[`./locales/${resolveLanguage(language)}.json`]!();
}
