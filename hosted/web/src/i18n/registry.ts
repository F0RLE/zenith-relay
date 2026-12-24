import registry from "./registry.json" with { type: "json" };
import { english, sharedMessages } from "./sharedMessages";
import type { Messages } from "./types";

export type Locale = keyof typeof registry;
type LocaleMetadata = {
  label: string;
  direction: "ltr" | "rtl";
  weekStart: number;
  shared?: boolean;
};
const metadata = registry as Record<Locale, LocaleMetadata>;

export const locales = (Object.keys(metadata) as Locale[]).map(code => ({
  code, ...metadata[code],
  async load(): Promise<Partial<Messages>> {
    if (code === "en") return english;
    const [local, common] = await Promise.all([
      import(`./messages/${code}.json`),
      metadata[code].shared ? import(`../../../../shared/frontend/i18n/${code}.json`) : undefined,
    ]);
    return common ? { ...local.default, ...sharedMessages(common.default) } : local.default;
  },
}));

export function languageCode(locale: Locale) {
  return locale.split("-")[0]!.toUpperCase();
}

export const defaultLocale: Locale = "en";
export const localeStorageKey = "relay-hosted-locale";

export function resolveLocale(value: unknown): Locale {
  return locales.find(locale => locale.code === value)?.code ?? defaultLocale;
}

export function localeDefinition(code: Locale) {
  return locales.find(locale => locale.code === code)!;
}
