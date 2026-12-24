import type { i18n } from "i18next";
import { preferenceStorage } from "../platform/appearance";
import type { TranslationResource } from "./resources";
import { fallbackLanguage, languageChain, locales, resolveLanguage, type LocaleDefinition } from "./registry";

export const LANGUAGE_KEY = "relay.language";

export function readLanguagePreference(): string | null {
  try { return preferenceStorage()?.getItem(LANGUAGE_KEY) ?? null; } catch { return null; }
}

export function createLanguageController(instance: i18n, load: (language: string) => Promise<TranslationResource>, available: readonly LocaleDefinition[] = locales) {
  let revision = 0;
  let state = { system: fallbackLanguage, selection: "system", pending: false, failed: false };
  const listeners = new Set<() => void>();
  function update(patch: Partial<typeof state>) {
    state = { ...state, ...patch };
    listeners.forEach(notify => notify());
  }
  const pending = new Map<string, Promise<TranslationResource>>();
  const retained = new Set<string>();
  const resolve = (value?: string | null) => resolveLanguage(value, available);
  const chain = (value?: string | null) => languageChain(value, available);
  const ensure = (language: string) => {
    let request = pending.get(language);
    if (!request) {
      request = load(language).finally(() => { pending.delete(language); });
      pending.set(language, request);
    }
    return request;
  };
  return {
    snapshot: () => state,
    subscribe(notify: () => void) {
      listeners.add(notify);
      return () => { listeners.delete(notify); };
    },
    async initialize(systemLocale?: string | null, preference?: string | null) {
      update({ system: resolve(systemLocale) });
      await instance.init({
        resources: {}, lng: fallbackLanguage, supportedLngs: available.map(locale => locale.code),
        fallbackLng: code => chain(code).filter(candidate => candidate !== resolve(code)),
        load: "currentOnly", interpolation: { escapeValue: false }, returnNull: false, returnEmptyString: false,
      });
      try { return await this.change(preference ?? "system", false); }
      catch { return this.change(fallbackLanguage, false); }
    },
    async updateSystem(locale: string) {
      const system = resolve(locale);
      if (system === state.system) return;
      update({ system });
      // The native answer can arrive after a manual selection has started.
      if (state.selection === "system" && !state.pending) await this.change("system", false);
    },
    async change(value?: string | null, persist = true): Promise<boolean> {
      const current = ++revision;
      const selection = value === "system" ? value : resolve(value);
      const language = selection === "system" ? state.system : selection;
      if (persist) update({ pending: true, failed: false });
      try {
        const required = chain(language);
        const missing = required.filter(code => !retained.has(code));
        const bundles = await Promise.all(missing.map(ensure));
        if (current !== revision) return false;
        if (selection === "system" && language !== state.system) return this.change(selection, persist);
        missing.forEach((code, index) => instance.addResourceBundle(code, "translation", bundles[index]!));
        for (const code of required) { retained.delete(code); retained.add(code); }
        // The active chain is at the end, so only evict older inactive bundles.
        for (const code of retained) {
          if (retained.size <= Math.max(4, required.length)) break;
          instance.removeResourceBundle(code, "translation");
          retained.delete(code);
        }
        await instance.changeLanguage(language);
      } catch (error) {
        if (current !== revision) return false;
        update({ pending: false, failed: true });
        throw error;
      }
      if (current !== revision) return false;
      if (persist) {
        try { preferenceStorage()?.setItem(LANGUAGE_KEY, selection); } catch { /* Preference persistence is optional. */ }
      }
      update({ selection, pending: false, failed: false });
      return true;
    },
  };
}
