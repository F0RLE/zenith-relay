import i18next from "i18next";
import { createTranslationLoader, type TranslationResource } from "./resources";
import { createLanguageController, readLanguagePreference } from "./controller";

const loadTranslations = createTranslationLoader(import.meta.glob<TranslationResource>("./locales/*.json", { import: "default" }));
export const languages = createLanguageController(i18next, loadTranslations);

export async function initI18n(systemLocale: Promise<string | null>) {
  // Prefer a native answer that arrived during appearance restoration, but never wait on IPC.
  const locale = await Promise.race([systemLocale, null]);
  await languages.initialize(locale || navigator.language, readLanguagePreference());
  if (!locale) void systemLocale.then(value => value ? languages.updateSystem(value) : undefined)
    .catch(() => { /* Keep the working dictionary. */ });
}
